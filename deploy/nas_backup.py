#!/usr/bin/env python3
"""Cold snapshots for the standard single-container NAS deployment."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import uuid

ROOTS = ("data", "var/lib/postgresql", "media")
FORMAT = "vane-nas-cold-1"
IMAGE = re.compile(r"sha256:[0-9a-f]{64}")


def docker(*args, **kwargs):
    return subprocess.check_output(["docker", *args], **kwargs).decode().strip()


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(stream):
    h = hashlib.sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b""):
        h.update(block)
    stream.seek(0)
    return h.hexdigest()


def check_archive(stream):
    required = {"data/master.key", "data/admin.phc", "var/lib/postgresql/18/docker/PG_VERSION",
                "var/lib/postgresql/18/docker/global/pg_control", "media/Movies", "media/TV"}
    with tarfile.open(fileobj=stream, mode="r:") as archive:
        for member in archive:
            name = member.name
            if name == "data/master.key":
                require(member.size == 32, "主密钥文件长度不匹配")
            require(any(name == root or name.startswith(root + "/") for root in ROOTS)
                    and ".." not in name.split("/") and (member.isfile() or member.isdir()),
                    "快照中存在不支持的路径、链接或特殊文件")
            if name in required:
                if name.startswith("media/"):
                    require(member.isdir(), "媒体目录无效")
                else:
                    require(member.isfile() and member.size > 0, "配套文件为空")
                required.remove(name)
    require(not required, "快照缺少管理密码、主密钥、数据库或媒体目录")
    stream.seek(0)


def source(container):
    # Query only non-secret container fields. Never serialize the environment.
    require(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", container), "容器名称无效")
    raw = docker("inspect", "--type", "container", "--format",
                 "{{.Id}} {{.Image}} {{.State.Status}} {{json .Mounts}}", container)
    cid, image, state, mounts = raw.split(" ", 3)
    require(state == "exited", "请先正常停止原项目，保留已停止的容器")
    require(docker("inspect", "--format", "{{json .Config.Cmd}}", cid) == '["nas"]',
            "仅适用于单镜像 nas 服务")
    paths = {m["Destination"]: m for m in json.loads(mounts)}
    require(set(paths) == {"/" + root for root in ROOTS}
            and paths["/media"]["Type"] == "bind"
            and all(paths["/" + r]["Type"] == "volume" for r in ROOTS[:2]),
            "需要标准 data、database 卷及独立 media 挂载")
    return cid, image, paths


def create(container, output):
    cid, image, mounts = source(container)
    require(all(not output.resolve().is_relative_to(Path(m["Source"]).resolve()) for m in mounts.values()),
            "快照目录必须在媒体目录之外")
    output.mkdir(mode=0o700)
    with (output / "snapshot.tar").open("x+b") as stream:
        subprocess.run(["docker", "run", "--rm", "--network", "none", "--user", "0",
                        "--volumes-from", cid + ":ro", "--entrypoint", "bash", image, "-ec",
                        """export LC_ALL=C
                        test "$(cat "$PGDATA/PG_VERSION")" = 18
                        test ! -e "$PGDATA/postmaster.pid"
                        pg_controldata "$PGDATA" | grep -Eq '^Database cluster state: +shut down$'
                        cd /
                        tar --numeric-owner -cf - data var/lib/postgresql media"""],
                       stdout=stream, check=True)
        require(source(cid) == (cid, image, mounts), "备份期间来源发生变化")
        stream.seek(0)
        check_archive(stream)
        manifest = dict(format=FORMAT, image=image, sha256=digest(stream))
    with (output / "manifest.json").open("x") as file:
        json.dump(manifest, file, indent=2)
    print("快照已保存，请另存原 Compose、环境配置和镜像", image)


def verify(folder, image, stream):
    manifest = json.loads((folder / "manifest.json").read_text())
    require(isinstance(manifest, dict) and manifest.get("format") == FORMAT, "快照格式不匹配")
    require(IMAGE.fullmatch(image) and manifest.get("image") == image, "必须使用备份时的原镜像 ID")
    require(digest(stream) == manifest.get("sha256"), "快照校验失败")
    check_archive(stream)


PREPARE = """
test -s /data/master.key
test -s /data/admin.phc
gosu vane test -r /data/master.key
gosu vane test -r /data/admin.phc
# A host bind may have supplied write access via ACLs absent from Docker volumes.
for dir in /media/Movies /media/TV; do
    if ! gosu vane test -w "$dir" || ! gosu vane test -x "$dir"; then
        chown vane:vane "$dir"
        chmod u+rwx "$dir"
    fi
done
test "$(cat "$PGDATA/PG_VERSION")" = 18
gosu postgres pg_ctl -D "$PGDATA" -o "-c listen_addresses='' -c unix_socket_directories=/var/run/postgresql" -w start
trap 'gosu postgres pg_ctl -D "$PGDATA" -m fast -w stop' EXIT
export VANE_DATABASE_URL='postgres://postgres@localhost/vane?host=/var/run/postgresql'
gosu postgres vane prepare-recovery --restore-id "$1"
gosu postgres psql -XAt -d vane -v ON_ERROR_STOP=1 -c "SELECT epoch FROM recovery_admission WHERE held" | grep -Fx "$1"
"""


def restore(folder, image, output):
    with (folder / "snapshot.tar").open("rb") as stream:
        verify(folder, image, stream)
        require(docker("image", "inspect", "--format", "{{.Id}}", image) == image, "缺少原镜像")
        output.mkdir(mode=0o700)
        epoch = str(uuid.uuid4())
        (output / "restore-id").write_text(epoch + "\n")
        volumes = {}
        args = ["--network", "none", "--user", "0", "--entrypoint", "bash"]
        for key, root in zip(("data", "database", "media"), ROOTS):
            volume = docker("volume", "create", "--label", "vane.restore=" + epoch)
            volumes[key] = dict(external=True, name=volume)
            args += ["--mount", "type=volume,volume-nocopy,src=" + volume + ",dst=/" + root]
            (output / "volumes.json").write_text(json.dumps(volumes, indent=2))
        subprocess.run(["docker", "run", "--rm", "-i", *args, image, "-ec",
                        "cd / && tar --numeric-owner --keep-old-files --delay-directory-restore -xpf -"], stdin=stream, check=True)
        docker("run", "--rm", *args, image, "-ec", PREPARE, "restore", epoch)
        service = dict(image=image, user="0:0", command=["nas"], init=True, network_mode="none",
                       stop_grace_period="90s", healthcheck=dict(interval="2s", retries=30), environment={"VANE_SETUP_CODE": "${VANE_SETUP_CODE:?请设置初始化码}"},
                       volumes=[key + ":/" + root for key, root in zip(volumes, ROOTS)])
        spec = dict(name="vane-restore-" + epoch, services={"vane": service}, volumes=volumes)
        (output / "compose.yaml").write_text(json.dumps(spec, indent=2, ensure_ascii=False))
        print("新卷已启用恢复保护，隔离项目尚未启动", output / "compose.yaml")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    backup = commands.add_parser("create")
    backup.add_argument("container")
    backup.add_argument("output", type=Path)
    for name in ("verify", "restore"):
        command = commands.add_parser(name)
        command.add_argument("folder", type=Path)
        command.add_argument("image")
        if name == "restore":
            command.add_argument("output", type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    if args.command == "create":
        create(args.container, args.output)
    elif args.command == "restore":
        restore(args.folder, args.image, args.output)
    else:
        with (args.folder / "snapshot.tar").open("rb") as stream:
            verify(args.folder, args.image, stream)
        print("快照校验通过")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError:
        sys.exit("Docker 操作失败，保留原项目及已生成的文件和新卷，请检查后重试")
    except (OSError, ValueError, tarfile.TarError) as error:
        sys.exit(str(error))
