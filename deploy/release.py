#!/usr/bin/env python3
"""Release identity, tested-image promotion and a source-free Compose bundle."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
SHA = re.compile(r"[0-9a-f]{40}")
RELEASE = re.compile(r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-(?:beta|rc)\.(0|[1-9][0-9]*))?")


def identity(env, version):
    revision = env.get("GITHUB_SHA", "")
    repo = env.get("GITHUB_REPOSITORY", "")
    if not SHA.fullmatch(revision) or not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo):
        raise ValueError("invalid repository or revision")
    ref = env.get("GITHUB_REF", "")
    if env.get("GITHUB_EVENT_NAME") == "workflow_dispatch" or (
        env.get("GITHUB_EVENT_NAME") == "push" and ref.startswith("refs/heads/")
    ):
        if ref != "refs/heads/" + env.get("VANE_DEFAULT_BRANCH", ""):
            raise ValueError("candidate runs must use the default branch")
        tag = "candidate-" + revision
    elif env.get("GITHUB_EVENT_NAME") == "push" and ref.startswith("refs/tags/"):
        tag = ref.removeprefix("refs/tags/")
        if not RELEASE.fullmatch(tag) or tag[1:] != version:
            raise ValueError("release tag must exactly match the Cargo version (stable, beta.N or rc.N)")
    else:
        raise ValueError("unsupported release event")
    return {"image": "ghcr.io/" + repo.lower(), "tag": tag, "version": version}


def cargo_version():
    # Only this project's single literal workspace version is accepted.
    section = (ROOT / "Cargo.toml").read_text().split("[workspace.package]\n", 1)[1].split("\n[", 1)[0]
    match = re.search(r'^version = "([0-9A-Za-z.+-]+)"$', section, re.M)
    if not match:
        raise ValueError("missing literal workspace version")
    return match[1]


def command(*args):
    return subprocess.check_output(args, text=True).strip()


class ExistingTag(ValueError):
    pass


def require_unused_tag(ref):
    result = subprocess.run(
        ["docker", "buildx", "imagetools", "inspect", ref],
        capture_output=True, text=True)
    if result.returncode == 0:
        raise ExistingTag("refusing to overwrite existing image tag: " + ref)
    # Authentication, rate limits and network errors must not mean "absent".
    missing = re.search(r"(?:manifest unknown|name unknown)\b", result.stderr, re.I)
    missing = missing or re.search(re.escape(ref) + r": not found\s*$", result.stderr, re.I)
    if not missing:
        raise RuntimeError("cannot establish that the destination tag is unused")


def validate_manifest(manifest, refs):
    entries = manifest["manifests"]
    platforms = {(entry["platform"]["os"], entry["platform"]["architecture"])
                 for entry in entries}
    if len(entries) != 2 or platforms != {("linux", "amd64"), ("linux", "arm64")}:
        raise ValueError("published manifest must contain exactly the two tested platforms")
    expected = dict(zip(("amd64", "arm64"), (ref.split("@", 1)[1] for ref in refs)))
    if len(refs) != 2 or any(entry["digest"] != expected[entry["platform"]["architecture"]]
                             for entry in entries):
        raise ValueError("published manifest does not reference the tested images")
    if not re.fullmatch(r"sha256:[0-9a-f]{64}", manifest["digest"]):
        raise ValueError("invalid manifest digest")
    return platforms


def render_compose(spec, image):
    # Do not read or embed the operator's .env, local override, or host paths.
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("VANE_", "COMPOSE_", "PG")) and k != "NAS_IP"}
    with tempfile.NamedTemporaryFile() as empty:
        result = subprocess.check_output(
            ["docker", "compose", "--env-file", empty.name, "-f", str(ROOT / spec),
             "config", "--no-interpolate", "--no-path-resolution", "--no-normalize", "--format", "json"],
            env=env, cwd=ROOT, text=True)
    config = json.loads(result)
    config.pop("name", None)
    for service in ("vane", "migrate"):
        config["services"][service].pop("build", None)
        config["services"][service]["image"] = "${VANE_IMAGE:-" + image + "}"
    return config


def bundle(output, image, version, revision):
    if not re.fullmatch(r"ghcr\.io/[a-z0-9_.-]+/[a-z0-9_.-]+@sha256:[0-9a-f]{64}", image):
        raise ValueError("deployment bundle requires an exact GHCR manifest digest")
    if not SHA.fullmatch(revision) or not re.fullmatch(r"[0-9A-Za-z.+-]+", version):
        raise ValueError("invalid bundle identity")
    output.mkdir(parents=True, exist_ok=True)
    archive = output / "vane-deploy.tar.gz"
    if archive.exists():
        raise ValueError("refusing to overwrite an existing deployment bundle")
    templates = []
    for name in ("compose.yaml", "compose.external.yaml"):
        template = (ROOT / "deploy/nas" / name).read_text()
        rendered, count = re.subn(
            r"(?m)^(?:    # [^\n]*VANE_IMAGE[^\n]*\n)?    image: (?:\$\{VANE_IMAGE:-[^}]+\}|vane:nas-local)$",
            "    image: " + image,
            template,
        )
        if count != 1:
            raise ValueError("expected one NAS application image")
        dest = output / name
        with dest.open("x") as stream:
            stream.write(rendered)
        templates.append(dest)
    with tempfile.TemporaryDirectory(prefix="vane-release-") as directory:
        root = Path(directory) / "vane-deploy"
        root.mkdir()
        for spec in ("docker-compose.yml",):
            dest = root / spec
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(json.dumps(render_compose(spec, image), indent=2) + "\n")
        (root / "deploy/nas").mkdir(parents=True)
        for template in templates:
            shutil.copyfile(template, root / "deploy/nas" / template.name)
        files = [".env.example", "deploy/backup.py", "deploy/backup_data.py", "deploy/trigger_path.py", "deploy/admin_request.py",
                 "docs/deployment.md", "docs/guide.md", "docs/features.md"]
        files.extend(str(path.relative_to(ROOT)) for path in sorted((ROOT / "docs/examples").glob("*"))
                     if path.is_file() and path.suffix in (".json", ".yml", ".yaml"))
        for name in files:
            dest = root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, dest)
            dest.chmod(0o755 if name.endswith((".py", ".sh")) else 0o644)
        guide = root / "docs/deployment.md"
        intro, remainder = guide.read_text().split("<!-- repository-install -->")
        _, steps = remainder.split("<!-- /repository-install -->")
        guide.write_text(intro +
                         "本包模板固定到 [本次镜像摘要](../RELEASE.json)。请使用新项目、空媒体目录和空库。" +
                         steps.replace("../deploy/nas/beta4/", "../deploy/nas/"))
        index = root / "docs/README.md"
        index.write_text("# 离线文档\n\n[部署与维护](deployment.md) · [使用与排障](guide.md) · "
                         "[功能与行为契约](features.md)\n\n"
                         "开发、历史和验证资料请在对应源码仓库查阅。\n")
        (root / "RELEASE.json").write_text(json.dumps({
            "version": version, "revision": revision, "image": image,
            "platforms": ["linux/amd64", "linux/arm64"],
        }, indent=2) + "\n")
        (root / "README.md").write_text(
            "# Vane 镜像部署包\n\n从 [部署与维护](docs/deployment.md) 开始。更多内容见[离线文档](docs/README.md)。\n\n"
            "deploy/nas 下可选独立 PostgreSQL 服务或外部数据库。两者使用同一 Vane 镜像摘要。"
            "首次安装请使用独立项目和空目录。\n")
        with tarfile.open(archive, "x:gz") as tar:
            tar.add(root, arcname="vane-deploy")
    (output / "SHA256SUMS").write_text("".join(
        hashlib.sha256(path.read_bytes()).hexdigest() + "  " + path.name + "\n"
        for path in (archive, *templates)))
    return archive


def publish_manifest(ref, refs):
    try:
        require_unused_tag(ref)
    except ExistingTag:
        # Reuse only an immutable tag containing the identical tested images.
        pass
    else:
        command("docker", "buildx", "imagetools", "create", "--tag", ref, *refs)
    manifest = json.loads(command("docker", "buildx", "imagetools", "inspect", ref,
                                  "--format", "{{json .Manifest}}"))
    return manifest["digest"], validate_manifest(manifest, refs)


PUSH_BACKOFF = (1, 2, 4)


def transient_push_error(message):
    # Docker may print several layer failures. A permanent error takes precedence.
    if re.search(r"unauthorized|denied|forbidden|authentication required|no basic auth credentials|"
                 r"insufficient[ _]scope|invalid token|\b(?:401|403)\b|x509:|certificate verify failed|"
                 r"invalid reference|immutable|name unknown|manifest invalid|invalid manifest|"
                 r"invalid digest|digest[_ ](?:invalid|mismatch|verification failed)|"
                 r"digest does not match|signature verification failed", message, re.I):
        return False
    return bool(re.search(
        r"\b(?:unknown blob|blob[ _]unknown|i/o timeout|tls handshake timeout|"
        r"context deadline exceeded|client\.timeout exceeded|temporary failure in name resolution|"
        r"connection (?:reset|refused|timed out|aborted)|broken pipe|unexpected EOF)\b|"
        r"(?:^|: )EOF\s*$|"
        r"\b(?:HTTP(?:/\d(?:\.\d)?)?|status(?: code)?)[ :]+"
        r"(?:408|429|500|502|503|504)\b|"
        r"\b(?:500 internal server error|502 bad gateway|503 service unavailable|504 gateway timeout)\b",
        message, re.I | re.M))


def push_staging(staging):
    for attempt in range(len(PUSH_BACKOFF) + 1):
        result = subprocess.run(["docker", "push", staging], capture_output=True,
                                text=True, errors="replace")
        if result.returncode == 0:
            return
        # Registry diagnostics can contain signed URLs. Never echo raw output.
        if (result.returncode < 0 or attempt == len(PUSH_BACKOFF)
                or not transient_push_error(result.stderr + "\n" + result.stdout)):
            raise RuntimeError(f"docker push {staging} failed on attempt {attempt + 1} "
                               f"(exit {result.returncode})")
        delay = PUSH_BACKOFF[attempt]
        print(f"Transient docker push failure for {staging}, retrying in {delay}s",
              file=sys.stderr, flush=True)
        time.sleep(delay)


def staging_ref(image, digests):
    matches = [value for value in digests or [] if value.startswith(image + "@")]
    if len(matches) != 1 or not re.fullmatch(r"sha256:[0-9a-f]{64}", matches[0].split("@", 1)[1]):
        raise ValueError("missing, ambiguous or invalid staging image digest")
    return matches[0]


def publish(images, output):
    env = os.environ
    image, tag, version = (env[k] for k in ("VANE_IMAGE", "VANE_IMAGE_TAG", "VANE_RELEASE_VERSION"))
    expected = identity(env, cargo_version())
    if expected != {"image": image, "tag": tag, "version": version}:
        raise ValueError("publish metadata does not match this checkout")
    revision = env["GITHUB_SHA"]
    refs = []
    for arch in ("amd64", "arm64"):
        command("docker", "load", "-i", str(images / ("vane-" + arch + ".tar")))
        local = "vane:release-" + arch
        inspect = json.loads(command("docker", "image", "inspect", local))[0]
        if (inspect["Os"], inspect["Architecture"]) != ("linux", arch):
            raise ValueError("artifact architecture mismatch")
        if inspect["Config"]["Labels"]["org.opencontainers.image.revision"] != revision:
            raise ValueError("artifact revision mismatch")
        # Unique staging tags prevent a retry from mixing another run's builds.
        staging = f"{image}:build-{env['GITHUB_RUN_ID']}-{env['GITHUB_RUN_ATTEMPT']}-{arch}"
        command("docker", "tag", local, staging)
        push_staging(staging)
        digests = json.loads(command("docker", "image", "inspect", staging))[0]["RepoDigests"]
        refs.append(staging_ref(image, digests))
    # Check after staging creates the package (a never-created GHCR package can
    # reject pulls with an auth error). No release tag has been written yet.
    # Workflow concurrency serializes this ref; administrators must also keep
    # these version tags immutable outside the workflow.
    digest, platforms = publish_manifest(image + ":" + tag, refs)
    pinned = image + "@" + digest
    bundle(output, pinned, version, revision)
    (output / "image.json").write_text(json.dumps({
        "image": pinned, "tag": image + ":" + tag, "version": version, "revision": revision,
        "platforms": sorted(os_name + "/" + arch for os_name, arch in platforms),
    }, indent=2) + "\n")
    with open(env["GITHUB_STEP_SUMMARY"], "a") as summary:
        summary.write(f"Published `{image}:{tag}`\n\n`{pinned}`\n\n"
                      f"Version `{version}`, revision `{revision}`.\n\n"
                      "Download the deployment artifact and verify SHA256SUMS. "
                      "Image validation does not replace NAS/client acceptance.\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("metadata")
    pack = sub.add_parser("bundle")
    pack.add_argument("output", type=Path)
    pack.add_argument("--image", required=True)
    pack.add_argument("--revision", required=True)
    pub = sub.add_parser("publish")
    pub.add_argument("images", type=Path)
    pub.add_argument("output", type=Path)
    args = parser.parse_args()
    if args.action == "metadata":
        for key, value in identity(os.environ, cargo_version()).items():
            print(key + "=" + value)
    elif args.action == "bundle":
        bundle(args.output, args.image, cargo_version(), args.revision)
    else:
        publish(args.images, args.output)


if __name__ == "__main__":
    main()
