"""Read and preserve an explicitly supplied, quiescent /data snapshot.

This module never stops a service, writes a source, follows an entry link or
overwrites a destination. Root paths may use system directory aliases; the
final root and every child are opened without following links.
"""
import hashlib
import json
import os
from pathlib import Path
import stat

DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
FILE = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC
CHUNK = 1024 * 1024
MAX_ENTRIES = 16384
MAX_DEPTH = 64


def same_json(left, right):
    # JSON types matter: Python equality alone treats true, 1 and 1.0 alike.
    return json.dumps(left, sort_keys=True, separators=(",", ":")) == json.dumps(right, sort_keys=True, separators=(",", ":"))


def fact(value):
    return (value.st_dev, value.st_ino, value.st_uid, value.st_gid, value.st_mode,
            value.st_nlink, value.st_size, value.st_mtime_ns, value.st_ctime_ns)


def names(fd):
    with os.scandir(fd) as entries:
        return sorted(entry.name for entry in entries)


def unchanged(fd, parent, name, before):
    if fact(os.fstat(fd)) != before or fact(os.stat(name, dir_fd=parent, follow_symlinks=False)) != before:
        raise ValueError("data snapshot changed during inspection")


def stream(fd, out=None):
    digest = hashlib.sha256()
    size = 0
    while True:
        block = os.read(fd, CHUNK)
        if not block:
            break
        size += len(block)
        digest.update(block)
        if out is not None:
            out.write(block)
    return str(size), digest.hexdigest()


class Snapshot:
    """Fixed source root and repeatable byte inventory, including empty dirs."""

    def __init__(self, path):
        self.path = Path(path).absolute()
        self.fd = os.open(self.path, DIRECTORY)
        self.root = fact(os.fstat(self.fd))
        self.entries = None
        self.facts = None

    def __enter__(self):
        return self

    def __exit__(self, *_):
        os.close(self.fd)

    def check_root(self):
        if fact(os.fstat(self.fd)) != self.root or fact(os.stat(self.path, follow_symlinks=False)) != self.root:
            raise ValueError("data snapshot root changed during inspection")

    def inspect(self, destination=None):
        self.check_root()
        result = []
        facts = {}

        def visit(fd, relative, target, depth):
            if depth > MAX_DEPTH:
                raise ValueError("data snapshot exceeds directory depth budget")
            before = fact(os.fstat(fd))
            found = names(fd)
            for name in found:
                if not name or name in (".", "..") or "/" in name or "\\" in name or any(ord(c) < 32 or ord(c) == 127 for c in name):
                    raise ValueError("invalid data snapshot entry name")
                path = relative + name
                observed = os.stat(name, dir_fd=fd, follow_symlinks=False)
                saved = fact(observed)
                facts[path] = saved
                if len(result) >= MAX_ENTRIES:
                    raise ValueError("data snapshot exceeds entry budget")
                if stat.S_ISDIR(observed.st_mode):
                    child = os.open(name, DIRECTORY, dir_fd=fd)
                    try:
                        if fact(os.fstat(child)) != saved:
                            raise ValueError("data snapshot directory changed")
                        result.append({"path": path, "kind": "directory", "mode": stat.S_IMODE(observed.st_mode)})
                        child_target = None
                        try:
                            if target is not None:
                                os.mkdir(name, mode=0o700, dir_fd=target)
                                child_target = os.open(name, DIRECTORY, dir_fd=target)
                            visit(child, path + "/", child_target, depth + 1)
                            if child_target is not None:
                                os.fchmod(child_target, stat.S_IMODE(observed.st_mode))
                                os.fsync(child_target)
                                unchanged(child_target, target, name, fact(os.fstat(child_target)))
                        finally:
                            if child_target is not None:
                                os.close(child_target)
                        unchanged(child, fd, name, saved)
                    finally:
                        os.close(child)
                elif stat.S_ISREG(observed.st_mode) and observed.st_nlink == 1:
                    if relative == "token-recovery/" and observed.st_uid != os.fstat(fd).st_uid:
                        raise ValueError("credential snapshot file owner differs from its journal directory")
                    child = os.open(name, FILE, dir_fd=fd)
                    try:
                        if fact(os.fstat(child)) != saved:
                            raise ValueError("data snapshot file changed")
                        if target is None:
                            size, digest = stream(child)
                        else:
                            opened = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, 0o600, dir_fd=target)
                            with os.fdopen(opened, "wb") as out:
                                os.fchmod(out.fileno(), stat.S_IMODE(observed.st_mode))
                                size, digest = stream(child, out)
                                out.flush()
                                os.fsync(out.fileno())
                                unchanged(out.fileno(), target, name, fact(os.fstat(out.fileno())))
                        unchanged(child, fd, name, saved)
                        if size != str(observed.st_size):
                            raise ValueError("data snapshot file length changed")
                        result.append({"path": path, "kind": "file", "mode": stat.S_IMODE(observed.st_mode), "size": size, "sha256": digest})
                    finally:
                        os.close(child)
                else:
                    raise ValueError("data snapshot contains a link or special file")
            if names(fd) != found or fact(os.fstat(fd)) != before:
                raise ValueError("data snapshot directory changed during inspection")
            if target is not None:
                os.fsync(target)

        visit(self.fd, "", destination, 0)
        self.check_root()
        result.sort(key=lambda item: item["path"])
        if self.entries is not None and result != self.entries:
            raise ValueError("data snapshot contents changed during inspection")
        if self.facts is not None and facts != self.facts:
            raise ValueError("data snapshot objects changed between inspections")
        self.entries = result
        self.facts = facts
        return result

    def copy(self, destination):
        destination = Path(destination)
        if os.path.commonpath([self.path.resolve(), destination.resolve()]) == str(self.path.resolve()):
            raise ValueError("backup destination must be outside the data snapshot")
        parent = os.open(destination.parent, DIRECTORY)
        target = None
        try:
            os.mkdir(destination.name, mode=0o700, dir_fd=parent)
            target = os.open(destination.name, DIRECTORY, dir_fd=parent)
            entries = self.inspect(target)
            unchanged(target, parent, destination.name, fact(os.fstat(target)))
            os.fsync(parent)
            return entries
        finally:
            if target is not None:
                os.close(target)
            os.close(parent)

    def verify(self, expected):
        # Equality rejects malformed, missing, duplicated and foreign entries;
        # manifest paths are never opened or used as output paths.
        if not isinstance(expected, list) or not same_json(self.inspect(), expected):
            raise ValueError("data snapshot manifest or ciphertext checksum mismatch")
