"""Release identity and source-free deployment packaging boundaries."""
import copy
import hashlib
import io
import json
import os
import posixpath
import re
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import call, patch

from deploy import release


REVISION = "a" * 40
DIGEST = "sha256:" + "b" * 64
IMAGE = "ghcr.io/junerat/vane@" + DIGEST


class ReleaseIdentityTests(unittest.TestCase):
    def setUp(self):
        self.env = dict(GITHUB_SHA=REVISION, GITHUB_REPOSITORY="JuneRat/vane",
                        GITHUB_REF="refs/heads/main", VANE_DEFAULT_BRANCH="main",
                        GITHUB_EVENT_NAME="workflow_dispatch")

    def test_candidate_uses_full_revision_and_lowercase_repository(self):
        self.assertEqual(release.identity(self.env, "0.4.0-dev"), dict(
            image="ghcr.io/junerat/vane", tag="candidate-" + REVISION, version="0.4.0-dev"))
        with self.assertRaises(ValueError):
            release.identity(dict(self.env, GITHUB_REF="refs/heads/feature"), "0.4.0-dev")
        with self.assertRaises(ValueError):
            release.identity(dict(self.env, VANE_DEFAULT_BRANCH=""), "0.4.0-dev")
        self.assertEqual(release.identity(dict(self.env, GITHUB_EVENT_NAME="push"), "0.4.0-dev"),
                         release.identity(self.env, "0.4.0-dev"))
        with self.assertRaises(ValueError):
            release.identity(dict(self.env, GITHUB_EVENT_NAME="push", GITHUB_REF="refs/heads/topic"), "0.4.0-dev")

    def test_release_requires_exact_stable_beta_or_rc_version(self):
        for version in ("0.4.0", "0.4.0-rc.1", "0.5.0-beta.1"):
            env = dict(self.env, GITHUB_EVENT_NAME="push", GITHUB_REF="refs/tags/v" + version)
            self.assertEqual(release.identity(env, version)["tag"], "v" + version)
            with self.assertRaises(ValueError):
                release.identity(env, "0.4.0-dev")
        for tag in ("latest", "v0.4.0-dev", "v0.04.0", "v0.4.0-rc.01", "v0.5.0-beta.01", "v0.5.0-beta", "v0.4.0\nother=output"):
            with self.assertRaises(ValueError):
                release.identity(dict(self.env, GITHUB_EVENT_NAME="push", GITHUB_REF="refs/tags/" + tag), tag[1:])

    def test_invalid_origin_cannot_inject_workflow_outputs(self):
        for override in (dict(GITHUB_SHA="a" * 7), dict(GITHUB_SHA=REVISION + "\n"),
                         dict(GITHUB_REPOSITORY="owner/repo\nother=output"),
                         dict(GITHUB_EVENT_NAME="pull_request")):
            with self.assertRaises(ValueError):
                release.identity(dict(self.env, **override), "0.4.0-dev")

    def test_existing_tag_and_registry_errors_stop_publication(self):
        for status, error in ((0, ""), (1, "unauthorized"), (1, "429 Too Many Requests"),
                              (1, "connection timeout"), (1, "credentials not found in native keychain")):
            result = subprocess.CompletedProcess([], status, "", error)
            with patch.object(release.subprocess, "run", return_value=result):
                with self.assertRaises((ValueError, RuntimeError)):
                    release.require_unused_tag("ghcr.io/junerat/vane:candidate")
        result = subprocess.CompletedProcess([], 1, "", "manifest unknown: not found")
        with patch.object(release.subprocess, "run", return_value=result):
            release.require_unused_tag("ghcr.io/junerat/vane:candidate")
        result = subprocess.CompletedProcess([], 1, "", "ERROR: ghcr.io/junerat/vane:candidate: not found\n")
        with patch.object(release.subprocess, "run", return_value=result):
            release.require_unused_tag("ghcr.io/junerat/vane:candidate")

    def test_manifest_must_reference_both_tested_images(self):
        refs = ["ghcr.io/junerat/vane@sha256:" + c * 64 for c in "cd"]
        manifest = dict(digest=DIGEST, manifests=[
            dict(digest=ref.split("@")[1], platform=dict(os="linux", architecture=arch))
            for ref, arch in zip(refs, ("amd64", "arm64"))])
        release.validate_manifest(manifest, refs)
        for altered in (dict(manifest, manifests=manifest["manifests"][:1]),
                        dict(manifest, manifests=manifest["manifests"] * 2),
                        dict(manifest, digest="unknown")):
            with self.assertRaises(ValueError):
                release.validate_manifest(altered, refs)
        altered = copy.deepcopy(manifest)
        altered["manifests"][1]["digest"] = "sha256:" + "e" * 64
        with self.assertRaises(ValueError):
            release.validate_manifest(altered, refs)

    def test_publish_retries_only_push_per_architecture(self):
        image = IMAGE.split("@")[0]
        tag = "candidate-" + REVISION
        refs = [image + "@sha256:" + c * 64 for c in "cd"]
        stages = [image + ":build-42-1-" + arch for arch in ("amd64", "arm64")]
        responses = []
        for arch, ref in zip(("amd64", "arm64"), refs):
            labels = {"org.opencontainers.image.revision": REVISION}
            responses.extend(["", json.dumps([dict(Os="linux", Architecture=arch,
                                                    Config=dict(Labels=labels))]),
                              "", json.dumps([dict(RepoDigests=[ref])])])
        failure = subprocess.CompletedProcess([], 1, "unknown blob", "")
        success = subprocess.CompletedProcess([], 0, "", "")
        with tempfile.TemporaryDirectory() as directory, \
             patch.dict(os.environ, self.env, VANE_IMAGE=image, VANE_IMAGE_TAG=tag,
                        VANE_RELEASE_VERSION=release.cargo_version(), GITHUB_RUN_ID="42",
                        GITHUB_RUN_ATTEMPT="1", GITHUB_STEP_SUMMARY=directory + "/summary"), \
             patch.object(release, "command", side_effect=responses) as command, \
             patch.object(subprocess, "run", side_effect=[failure, success] * 2) as run, \
             patch.object(release.time, "sleep") as sleep, patch("sys.stderr", new_callable=io.StringIO), \
             patch.object(release, "publish_manifest", return_value=(DIGEST, set())) as manifest, \
             patch.object(release, "bundle"):
            release.publish(Path(directory), Path(directory))
            self.assertEqual([c.args[0] for c in run.call_args_list],
                             [["docker", "push", stage] for stage in stages for _ in range(2)])
            self.assertEqual(sleep.call_args_list, [call(1), call(1)])
            self.assertEqual([c.args[1] for c in command.call_args_list],
                             ["load", "image", "tag", "image"] * 2)
            manifest.assert_called_once_with(image + ":" + tag, refs)

    def test_retry_after_bundle_failure_never_replaces_existing_tag(self):
        refs = ["ghcr.io/junerat/vane@sha256:" + c * 64 for c in "cd"]
        manifest = dict(digest=DIGEST, manifests=[
            dict(digest=ref.split("@")[1], platform=dict(os="linux", architecture=arch))
            for ref, arch in zip(refs, ("amd64", "arm64"))])
        with patch.object(release, "require_unused_tag", side_effect=release.ExistingTag()), \
             patch.object(release, "command", return_value=json.dumps(manifest)) as command:
            self.assertEqual(release.publish_manifest("image:tag", refs)[0], DIGEST)
            for changed in (refs[::-1], [refs[0], IMAGE]):
                with self.assertRaises(ValueError):
                    release.publish_manifest("image:tag", changed)
            self.assertEqual(command.call_count, 3)
            self.assertTrue(all(call.args[3] == "inspect" for call in command.call_args_list))

    def test_registry_error_does_not_resume_or_create(self):
        with patch.object(release, "require_unused_tag", side_effect=RuntimeError()), \
             patch.object(release, "command") as command:
            with self.assertRaises(RuntimeError):
                release.publish_manifest("image:tag", [])
            command.assert_not_called()

    def test_bundle_requires_pinned_image_and_safe_revision(self):
        with tempfile.TemporaryDirectory() as directory:
            for image, revision in (("ghcr.io/junerat/vane:latest", REVISION), (IMAGE, "dirty")):
                with self.assertRaises(ValueError):
                    release.bundle(Path(directory), image, "0.4.0-dev", revision)


class StagingPushTests(unittest.TestCase):
    def test_staging_requires_one_valid_digest_for_the_target_repository(self):
        image = IMAGE.split("@")[0]
        other = "other@" + DIGEST
        self.assertEqual(release.staging_ref(image, [other, IMAGE]), IMAGE)
        for digests in (None, [], [other], [IMAGE[:-1]], [IMAGE, image + "@sha256:" + "d" * 64]):
            with self.subTest(digests=digests), self.assertRaises(ValueError):
                release.staging_ref(image, digests)

    @patch("sys.stderr", new_callable=io.StringIO)
    @patch.object(release.time, "sleep")
    @patch.object(subprocess, "run")
    def test_exhausts_backoff_without_logging_registry_output(self, run, sleep, stderr):
        run.side_effect = [subprocess.CompletedProcess([], 1, "", "secret-url: " + error)
                           for error in ("i/o timeout", "unexpected HTTP status: 503 Service Unavailable",
                                         "BLOB_UNKNOWN", "connection reset by peer")]
        with self.assertRaisesRegex(RuntimeError, "attempt 4") as failure:
            release.push_staging("image:build")
        self.assertEqual(run.call_count, 4)
        self.assertEqual(sleep.call_args_list, [call(1), call(2), call(4)])
        self.assertNotIn("secret-url", stderr.getvalue() + str(failure.exception))

    def test_permanent_and_unrecognized_failures_stop_immediately(self):
        for message in ("unauthorized: unknown blob", "denied: i/o timeout", "HTTP 403",
                        "digest mismatch: unexpected EOF", "invalid reference format",
                        "invalid digest: unknown blob", "layer: 500 MB", "unknown error"):
            with self.subTest(message=message), patch.object(release.time, "sleep") as sleep, \
                 patch.object(subprocess, "run", return_value=subprocess.CompletedProcess(
                     [], 1, "", message)) as run:
                with self.assertRaises(RuntimeError):
                    release.push_staging("image:build")
                run.assert_called_once()
                sleep.assert_not_called()


@unittest.skipUnless(shutil.which("docker"), "Docker Compose not installed")
class DeploymentBundleTests(unittest.TestCase):
    def test_bundle_is_source_free_and_preserves_compose_contract(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            poison = dict(VANE_PG_PASSWORD="local-secret-never-package", NAS_IP="192.0.2.99",
                          VANE_IMAGE="private.invalid/image", COMPOSE_FILE="missing-local-override.yml")
            with patch.dict(os.environ, poison):
                archive = release.bundle(output, IMAGE, "0.4.0-dev", REVISION)
            self.assertEqual((output / "SHA256SUMS").read_text().split()[0],
                             hashlib.sha256(archive.read_bytes()).hexdigest())
            quick = output / "compose.yaml"
            self.assertIn(hashlib.sha256(quick.read_bytes()).hexdigest() + "  compose.yaml",
                          (output / "SHA256SUMS").read_text())
            rendered = json.loads(subprocess.check_output(
                ["docker", "compose", "--env-file", os.devnull, "-f", str(quick),
                 "config", "--format", "json"], text=True,
                env={k: v for k, v in os.environ.items() if not k.startswith(("VANE_", "COMPOSE_"))}))
            services = rendered["services"]
            self.assertEqual(set(services), {"vane", "postgres"})
            self.assertEqual(services["vane"]["image"], IMAGE)
            external = output / "compose.external.yaml"
            self.assertIn(hashlib.sha256(external.read_bytes()).hexdigest() + "  compose.external.yaml",
                          (output / "SHA256SUMS").read_text())
            self.assertEqual(external.read_text().count("image: " + IMAGE), 1)
            with tarfile.open(archive) as tar:
                names = tar.getnames()
                self.assertFalse(any(Path(n).name in (".env", "Dockerfile", "Cargo.toml", "master.key") for n in names))
                self.assertTrue(all(not n.startswith("/") and ".." not in Path(n).parts for n in names))
                self.assertIn("vane-deploy/deploy/admin_request.py", names)
                pages = {name for name in names if name.endswith(".md")}
                self.assertEqual(pages, {"vane-deploy/" + doc for doc in (
                    "README.md", "docs/README.md", "docs/deployment.md",
                    "docs/guide.md", "docs/features.md")})
                for page in pages:
                    markdown = tar.extractfile(page).read().decode()
                    for link in re.findall(r"\]\(([^)#:\s]+)", markdown):
                        target = posixpath.normpath(posixpath.join(posixpath.dirname(page), link))
                        self.assertIn(target, names, (page, link))
                install = tar.extractfile("vane-deploy/docs/deployment.md").read().decode()
                self.assertIn("(../RELEASE.json)", install)
                self.assertNotIn("repository-install", install)
                self.assertNotIn("deploy/nas/beta4/", install)
                for source in (quick, external):
                    self.assertIn("(../deploy/nas/" + source.name + ")", install)
                    self.assertEqual(tar.extractfile("vane-deploy/deploy/nas/" + source.name).read(),
                                     source.read_bytes())
                self.assertNotIn("vane-deploy/deploy/nas_backup.py", names)
                for example in ("inbox-organizer-release.compose.yml", "inbox-organizer-write-window.compose.yml",
                                "inbox-organizer-numeric-pipeline.json"):
                    name = "vane-deploy/docs/examples/" + example
                    self.assertIn(name, names)
                    self.assertEqual(tar.extractfile(name).read(),
                                     (release.ROOT / "docs/examples" / example).read_bytes())
                for spec in ("docker-compose.yml",):
                    raw = tar.extractfile("vane-deploy/" + spec).read().decode()
                    self.assertNotIn("local-secret-never-package", raw)
                    self.assertNotIn(str(release.ROOT), raw)
                    self.assertNotIn("192.0.2.99", raw)
                    config = json.loads(raw)
                    self.assertNotIn("name", config)
                    for service in ("vane", "migrate"):
                        self.assertNotIn("build", config["services"][service])
                        self.assertEqual(config["services"][service]["image"], "${VANE_IMAGE:-" + IMAGE + "}")
                    # Compare normalized Compose after moving the package to another
                    # directory. Relative mounts must still resolve at its own location.
                    path = output / spec
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(raw)
                    empty = output / "empty.env"
                    empty.write_text("")
                    env = {k: v for k, v in os.environ.items() if not k.startswith(("VANE_", "COMPOSE_", "PG"))}
                    env.update(VANE_PG_PASSWORD="fixture", VANE_PG_RUNTIME_PASSWORD="runtime-fixture",
                               VANE_ADMIN_TOKEN="fixture",
                               VANE_INTERNAL_BASE="http://vane:10032", VANE_MEDIA_ROOT=str(output / "media"))
                    def normalized(path):
                        return json.loads(subprocess.check_output(
                            ["docker", "compose", "--env-file", str(empty), "-p", "release-fixture",
                             "-f", str(path), "config", "--format", "json"], env=env, text=True))
                    actual = normalized(path)
                    expected = normalized(release.ROOT / spec)
                    for service in ("vane", "migrate"):
                        expected["services"][service].pop("build")
                        expected["services"][service]["image"] = IMAGE
                    self.assertEqual(actual, expected)
                    self.assertEqual(actual["services"]["vane"]["environment"]["PGPASSWORD"], "runtime-fixture")
                    self.assertEqual(actual["services"]["migrate"]["environment"]["PGPASSWORD"], "fixture")
                    self.assertTrue(actual["networks"]["backend"]["internal"])
                    self.assertNotIn("ports", actual["services"]["postgres"])
            with self.assertRaises(ValueError):
                release.bundle(output, IMAGE, "0.4.0-dev", REVISION)


if __name__ == "__main__":
    unittest.main()
