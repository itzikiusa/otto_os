#!/usr/bin/env python3
"""SFTP v3 fixture. No network, no external processes, no paths outside this test."""
import io, os, pathlib, struct, sys

ROOT = pathlib.Path(__file__).resolve().parent
if '-b' in sys.argv:
    import shlex
    cmd, name = shlex.split(sys.stdin.read())
    p = pathlib.Path(name)
    assert cmd == 'rm' and p.name.startswith('.otto-transfer-') and ROOT in p.resolve().parents
    p.unlink(missing_ok=True)
    sys.exit()
host = sys.argv[-2]
assert host in ('isolated-fixture', 'alternate-fixture') and sys.argv[-1] == 'sftp'
assert '-J' in sys.argv and sys.argv[sys.argv.index('-J') + 1] == 'shared-fixture'
with (ROOT/'hosts').open('a') as f:
    print(host, file=f)

def u(n):
    return struct.pack('>I', n)
def field(b):
    return u(len(b)) + b
def number():
    return struct.unpack('>I', packet.read(4))[0]
def grab():
    return packet.read(number())
def path():
    p = pathlib.Path(os.fsdecode(grab()))
    assert ROOT in p.resolve().parents
    return p
def emit(kind, body):
    data = bytes([kind]) + seq + body
    sys.stdout.buffer.write(field(data))
    sys.stdout.buffer.flush()
def ok():
    emit(101, u(0))

read_opens = 0
while True:
    size = sys.stdin.buffer.read(4)
    if not size: break
    packet = io.BytesIO(sys.stdin.buffer.read(struct.unpack('>I', size)[0]))
    cmd = packet.read(1)[0]
    seq = packet.read(4)
    if cmd == 1:
        emit(2, field(b'posix-rename@openssh.com') + field(b'1') + field(b'statvfs@openssh.com') + field(b'2'))
    elif cmd == 7:
        try:
            info = path().lstat()
            emit(105, struct.pack('>IQIIIII',15,info.st_size,info.st_uid,info.st_gid,info.st_mode,0,int(info.st_mtime)))
        except FileNotFoundError:
            emit(101,u(2))
    elif cmd == 19:
        emit(104,u(1)+field(os.fsencode(os.readlink(path()))))
    elif cmd == 3:
        opened = path()
        flags = number()
        if flags == 1: read_opens += 1
        if flags & 8:
            opened.touch(mode=0o600, exist_ok=False)
        emit(102,field(b'file'))
    elif cmd == 4:
        ok()
    elif cmd == 5:
        assert grab() == b'file'
        with opened.open('rb') as src:
            src.seek(struct.unpack('>Q',packet.read(8))[0])
            if read_opens == 2 and src.tell() == 7*65536 and (ROOT/'get-drop').exists():
                (ROOT/'get-drop').unlink()
                sys.exit(1)
            emit(103,field(src.read(number())))
    elif cmd == 6:
        assert grab() == b'file'
        offset = struct.unpack('>Q',packet.read(8))[0]
        with (ROOT/'offsets').open('a') as log:
            print(offset, file=log)
        with opened.open('r+b') as dst:
            dst.seek(offset)
            dst.write(grab())
            position = dst.tell()
        if position == 7*65536 and (ROOT/'drop').exists():
            (ROOT/'drop').unlink()
            sys.exit(1)
        ok()
    elif cmd == 10:
        assert grab() == b'file'
        flags = number()
        (ROOT/'metadata-flags').write_text(str(flags))
        os.chmod(opened,number())
        if flags & 8: os.utime(opened,(number(),number()))
        ok()
    elif cmd == 200:
        ext = grab()
        if ext == b'statvfs@openssh.com':
            emit(201,struct.pack('>11Q',4096,1024,50000,42000,40000,0,0,0,0,0,0))
        else:
            assert ext == b'posix-rename@openssh.com'
            path().replace(path())
            ok()
    elif cmd == 18:
        src,dst = path(),path()
        assert not dst.exists()
        src.rename(dst)
        ok()
    else:
        raise ValueError(cmd)
