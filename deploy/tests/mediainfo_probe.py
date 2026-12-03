#!/usr/bin/env python3
"""Opt-in MediaInfo protocol probe using disposable, offline media servers."""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import signal
import subprocess as sp
import sys
import tempfile
from threading import Thread
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def wait(check, seconds=90):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(1)
    raise RuntimeError("timed out waiting for " + check.__name__)


def probe(kind, scenario):
    case = f"{kind}-{scenario}"
    root = Path("/work")
    base = "http://media:8096" + ("/emby" if kind == "emby" else "")
    token = ""

    def api(path, body=None):
        headers = {"Content-Type": "application/json", "Authorization":
                   'MediaBrowser Client="Probe", Device="Fixture", DeviceId="probe", Version="1"'}
        if token:
            headers["X-Emby-Token"] = token
        request = urllib.request.Request(base + path, headers=headers,
                                         data=None if body is None else json.dumps(body).encode())
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                raw = response.read()
                return json.loads(raw) if raw else {}
        except urllib.error.HTTPError as error:
            # Never include response bodies, authentication headers or query strings.
            raise RuntimeError(f"{request.get_method()} {path.split('?')[0]}: HTTP {error.code}") from None

    def available():
        try:
            return api("/System/Info/Public")
        except (OSError, RuntimeError):
            return None

    version = wait(available)["Version"]
    password = secrets.token_urlsafe(24)
    api("/Startup/Configuration", {"UICulture": "en-US", "MetadataCountryCode": "US",
                                    "PreferredMetadataLanguage": "en"})
    api("/Startup/User")
    api("/Startup/User", {"Name": "tester", "Password": password})
    if kind == "jellyfin":
        api("/Startup/RemoteAccess", {"EnableRemoteAccess": False,
                                      "EnableAutomaticPortMapping": False})
    api("/Startup/Complete", {})
    auth = api("/Users/AuthenticateByName", {"Username": "tester", "Pw": password})
    token, user_id = auth["AccessToken"], auth["User"]["Id"]

    folder = root / case / "Movie"
    folder.mkdir()
    folder.chmod(0o777)  # Writable to the media server: preservation is not enforced by a read-only mount.
    title, plot = "Vane locally authored title", "Preserve my local plot"
    nfo = folder / "Movie.nfo"
    nfo.write_text(f'<movie><title>{title}</title><plot>{plot}</plot>'
                   '<!-- Preserve this custom comment verbatim. --></movie>\n')
    nfo.chmod(0o666)
    strm = folder / "Movie.strm"
    strm.write_text("http://source:8181/item.mp4")
    strm.chmod(0o666)

    def fingerprint():
        return {path.name: {"sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
                            "mtime_ns": path.stat().st_mtime_ns}
                for path in (nfo, strm)}

    original = fingerprint()
    media = (root / ("sample-hdr10.mp4" if scenario == "hdr10" else "sample.mp4")).read_bytes()
    ready, hits = False, []

    class Origin(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_HEAD(self):
            self.respond(False)

        def do_GET(self):
            self.respond(True)

        def respond(self, body):
            hits.append({"method": self.command, "path": self.path,
                         "range": self.headers.get("Range"), "ready": ready})
            if not ready:
                self.send_error(503)
                return
            if self.path == "/item.mp4":
                self.send_response(302)
                self.send_header("Location", "/sample.mp4")
                self.end_headers()
                return
            if self.path != "/sample.mp4":
                self.send_error(404)
                return
            start, end = 0, len(media) - 1
            byte_range = self.headers.get("Range")
            if byte_range:
                first, last = byte_range.removeprefix("bytes=").split("-", 1)
                start = int(first) if first else max(0, len(media) - int(last))
                end = min(int(last), end) if first and last else end
                if start > end:
                    self.send_response(416)
                    self.send_header("Content-Range", f"bytes */{len(media)}")
                    self.end_headers()
                    return
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {start}-{end}/{len(media)}")
            else:
                self.send_response(200)
            self.send_header("Content-Type", "video/mp4")
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Content-Length", str(end - start + 1))
            self.end_headers()
            if body:
                try:
                    self.wfile.write(media[start:end + 1])
                except (BrokenPipeError, ConnectionResetError):
                    pass

    server = ThreadingHTTPServer(("", 8181), Origin)
    Thread(target=server.serve_forever, daemon=True).start()
    query = urllib.parse.urlencode({"name": "Fixture", "collectionType": "movies",
                                    "paths": "/media", "refreshLibrary": "true"})
    api("/Library/VirtualFolders?" + query, {})
    api("/Library/Refresh", {})

    def get_item():
        result = api(f"/Users/{user_id}/Items?Recursive=true&IncludeItemTypes=Movie"
                     "&Fields=Path,Overview,MediaStreams,MediaSources")
        return next((item for item in result["Items"]
                     if item.get("Path") == "/media/Movie/Movie.strm"), None)

    def local_item():
        item = get_item()
        return item if item and item.get("Name") == title and item.get("Overview") == plot else None

    def streams(item):
        keys = ("Type", "Codec", "Width", "Height", "Language", "Channels", "SampleRate",
                "VideoRange", "VideoRangeType", "ColorSpace", "ColorTransfer", "ColorPrimaries", "BitDepth")
        return [{key: stream[key] for key in keys if key in stream}
                for stream in item.get("MediaStreams", []) if stream.get("Codec")]

    report = {"kind": kind, "scenario": scenario, "version": version, "sample_bytes": len(media),
              "original_files": original, "stages": []}

    def record(stage, started):
        item = get_item()
        require(item is not None, "fixture item disappeared")
        snapshot = {"stage": stage, "streams": streams(item), "requests": hits[started:],
                    "files": fingerprint(),
                    "library_fields_intact": item.get("Name") == title and item.get("Overview") == plot,
                    "nfo_preserved": fingerprint()["Movie.nfo"] == original["Movie.nfo"],
                    "nfo_comment_preserved": "<!-- Preserve this custom comment verbatim. -->" in nfo.read_text()}
        report["stages"].append(snapshot)
        (root / f"{case}-result.json").write_text(json.dumps(report, indent=2) + "\n")
        print(f"{case} {version}: {stage}: {len(snapshot['streams'])} tracks, "
              f"{len(snapshot['requests'])} origin requests", flush=True)
        require(snapshot["files"]["Movie.strm"] == original["Movie.strm"], stage + ": STRM changed")
        if scenario != "nfo_saver":
            require(snapshot["files"] == original, stage + ": NFO changed")
        require(snapshot["library_fields_intact"], stage + ": title or plot changed")
        return snapshot

    item = wait(local_item)
    time.sleep(3)
    require(not record("import", 0)["streams"], "fixture already has tracks")
    ready = True
    started = len(hits)
    time.sleep(5)
    require(not record("idle_control", started)["streams"], "idle control unexpectedly probed")
    started = len(hits)
    api(f"/Items/{item['Id']}/Refresh?Recursive=false", {})
    time.sleep(20)
    record("single_item_refresh", started)
    started = len(hits)
    if scenario == "nfo_saver":
        libraries = api("/Library/VirtualFolders")
        library = next(value for value in libraries if value.get("Name") == "Fixture")
        options = library["LibraryOptions"]
        options["MetadataSavers"] = ["Nfo"]
        api("/Library/VirtualFolders/LibraryOptions", {"Id": library["ItemId"], "LibraryOptions": options})
        configured = next(value for value in api("/Library/VirtualFolders") if value.get("Name") == "Fixture")
        require(configured["LibraryOptions"].get("MetadataSavers") == ["Nfo"], "NFO saver setting was not saved")
        report["metadata_savers"] = configured["LibraryOptions"]["MetadataSavers"]
        time.sleep(3)
        enabled = record("nfo_saver_enabled_before_playback", len(hits))
        require(enabled["nfo_preserved"] and enabled["nfo_comment_preserved"], "enabling saver changed NFO before playback")
    response = api(f"/Items/{item['Id']}/PlaybackInfo?UserId={user_id}", {})
    report["playback_response_tracks"] = [len(source.get("MediaStreams", []))
                                         for source in response.get("MediaSources", [])]
    require(report["playback_response_tracks"] == [3], "PlaybackInfo response lacks fixture tracks")

    def has_tracks():
        return len(streams(get_item())) == 3

    wait(has_tracks, 30)
    warmed = record("playback_info", started)["streams"]
    require(any(s.get("Codec") == ("hevc" if scenario == "hdr10" else "h264") and s.get("Width") == 640 and s.get("Height") == 360
                for s in warmed), "missing video details")
    if scenario == "hdr10":
        video = next(s for s in warmed if s.get("Type") == "Video")
        hdr_fields = ("VideoRange", "VideoRangeType", "ColorSpace", "ColorTransfer", "ColorPrimaries", "BitDepth")
        report["hdr10_fields"] = {key: video.get(key) for key in hdr_fields}
        report["hdr10_missing_fields"] = [key for key in hdr_fields if video.get(key) is None]
        require(video.get("BitDepth") == 10, "HDR10 bit depth missing")
        require(video.get("ColorSpace") == "bt2020nc" and video.get("ColorTransfer") == "smpte2084"
                and video.get("ColorPrimaries") == "bt2020", "HDR10 color fields missing")
        require(video.get("VideoRange") == ("HDR" if kind == "jellyfin" else "HDR 10"), "unexpected HDR range dialect")
        require(video.get("VideoRangeType") == ("HDR10" if kind == "jellyfin" else None), "unexpected HDR range type dialect")
        response_video = next(s for s in response["MediaSources"][0]["MediaStreams"] if s.get("Type") == "Video")
        require({key: response_video.get(key) for key in hdr_fields} == report["hdr10_fields"], "response HDR fields differ from saved fields")
    if scenario == "nfo_saver":
        changed = report["stages"][-1]
        require(not changed["nfo_preserved"] and not changed["nfo_comment_preserved"], "PlaybackInfo did not trigger expected NFO saver rewrite")
        require(changed["files"]["Movie.nfo"]["sha256"] != original["Movie.nfo"]["sha256"]
                and changed["files"]["Movie.nfo"]["mtime_ns"] != original["Movie.nfo"]["mtime_ns"], "NFO rewrite fingerprints missing")
        report["nfo_behavior"] = "rewritten_by_media_server_saver"
    audio = {(s.get("Language"), s.get("Channels"), s.get("SampleRate"))
             for s in warmed if s.get("Type") == "Audio" and s.get("Codec") == "aac"}
    require(audio == {("eng", 2, 48000), ("jpn", 1, 44100)}, "missing audio details")
    started = len(hits)
    api(f"/Items/{item['Id']}/PlaybackInfo?UserId={user_id}", {})
    require(record("repeat_playback_info", started)["streams"] == warmed, "repeat changed tracks")
    ready = False
    started = len(hits)
    (root / "restart-ready").touch()
    wait(lambda: (root / "restart-done").exists())
    wait(available)
    restarted = record("after_restart_origin_unavailable", started)
    require(restarted["streams"] == warmed, "tracks did not survive restart")
    require(not restarted["requests"], "reading saved tracks unexpectedly accessed origin")
    if scenario == "nfo_saver":
        require(not restarted["nfo_comment_preserved"], "restart restored removed NFO comment")
    (root / f"{case}-result.json").write_text(json.dumps(report, indent=2) + "\n")
    server.shutdown()


def run(args):
    def docker(*command):
        return sp.check_output(["docker", *command], text=True).strip()

    # Resolve tags once; all containers, including ffmpeg, then use the captured image IDs.
    refs = {"jellyfin": args.jellyfin_image, "emby": args.emby_image, "python": args.python_image}
    images = {kind: docker("image", "inspect", "--format", "{{.Id}}", ref)
              for kind, ref in refs.items()}
    results = {"images": images, "references": refs, "servers": []}
    with tempfile.TemporaryDirectory(prefix="vane-mediainfo-") as directory:
        root = Path(directory)
        docker("run", "--rm", "--network", "none", "--entrypoint", "/usr/lib/jellyfin-ffmpeg/ffmpeg",
               "-v", f"{root}:/work", images["jellyfin"], "-v", "error",
               "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24",
               "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
               "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=44100",
               "-map", "0:v", "-map", "1:a", "-map", "2:a", "-t", "3",
               "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac",
               "-ac:a:0", "2", "-ac:a:1", "1", "-metadata:s:a:0", "language=eng",
               "-metadata:s:a:1", "language=jpn", "-movflags", "+faststart", "/work/sample.mp4")
        docker("run", "--rm", "--network", "none", "--entrypoint", "/usr/lib/jellyfin-ffmpeg/ffmpeg",
               "-v", f"{root}:/work", images["jellyfin"], "-v", "error",
               "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24",
               "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
               "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=44100",
               "-map", "0:v", "-map", "1:a", "-map", "2:a", "-t", "3",
               "-vf", "format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc",
               "-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p10le",
               "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc",
               "-x265-params", "log-level=error:pools=1:hdr10=1:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400",
               "-c:a", "aac", "-ac:a:0", "2", "-ac:a:1", "1", "-metadata:s:a:0", "language=eng",
               "-metadata:s:a:1", "language=jpn", "-movflags", "+faststart", "/work/sample-hdr10.mp4")
        for kind, scenario in ((kind, scenario) for scenario in ("sdr", "hdr10", "nfo_saver") for kind in ("jellyfin", "emby")):
            case = f"{kind}-{scenario}"
            network = "vane-mediainfo-" + uuid.uuid4().hex[:12]
            containers = []
            folder = root / case
            folder.mkdir(mode=0o777)
            folder.chmod(0o777)
            docker("network", "create", "--internal", network)
            try:
                media = docker("run", "-d", "--network", network, "--network-alias", "media",
                               "--log-driver", "none", "-v", f"{folder}:/media", images[kind])
                containers.append(media)
                worker = docker("run", "-d", "--network", network, "--network-alias", "source",
                                "-v", f"{root}:/work", "-v", f"{Path(__file__).resolve()}:/probe.py:ro",
                                images["python"], "python", "-u", "/probe.py", "--inside", kind, "--scenario", scenario)
                containers.append(worker)
                restarted = False
                deadline = time.monotonic() + 240
                while docker("inspect", "--format", "{{.State.Running}}", worker) == "true":
                    require(time.monotonic() < deadline, "probe exceeded four minutes")
                    if not restarted and (root / "restart-ready").exists():
                        docker("restart", media)
                        (root / "restart-done").touch()
                        restarted = True
                    time.sleep(1)
                print(docker("logs", worker), flush=True)
                result = root / f"{case}-result.json"
                if result.exists():
                    results["servers"].append(json.loads(result.read_text()))
                require(docker("inspect", "--format", "{{.State.ExitCode}}", worker) == "0",
                        case + " probe failed")
            finally:
                for container in reversed(containers):
                    docker("rm", "-fv", container)
                docker("network", "rm", network)
                for marker in ("restart-ready", "restart-done"):
                    (root / marker).unlink(missing_ok=True)
                if args.output:
                    args.output.write_text(json.dumps(results, indent=2) + "\n")
    print("Both media servers and all scenarios verified; disposable containers and network removed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--jellyfin-image", default="jellyfin/jellyfin:10.10")
    parser.add_argument("--emby-image", default="emby/embyserver:4.9.5.0")
    parser.add_argument("--python-image", default="python:3.13-alpine")
    parser.add_argument("--output", type=Path, help="save a sanitized JSON evidence report")
    parser.add_argument("--inside", choices=("emby", "jellyfin"), help=argparse.SUPPRESS)
    parser.add_argument("--scenario", choices=("sdr", "hdr10", "nfo_saver"), default="sdr", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.output:
        require(not args.output.exists(), "output already exists; choose a new report path")
    if args.inside:
        probe(args.inside, args.scenario)
    else:
        run(args)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    main()
