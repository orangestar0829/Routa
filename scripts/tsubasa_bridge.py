"""Experimental single-node UDP share-link bridge to a separately installed Yamabiko.

Not a protocol implementation. A URI is read privately from stdin, never argv.
"""
from __future__ import annotations

import argparse
import getpass
import ipaddress
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
import warnings
from urllib.parse import parse_qsl, unquote, urlsplit


class Invalid(Exception):
    """Only fixed, non-secret diagnostic text may be passed here."""


def parse_link(text):
    text = text.rstrip("\r\n")
    if not (0 < len(text) <= 8192) or any(ord(c) < 32 or ord(c) == 127 for c in text):
        raise Invalid("Expected one share link, without control characters.")
    if re.search(r"%(?![0-9A-Fa-f]{2})", text):
        raise Invalid("Invalid percent encoding.")
    try:
        u = urlsplit(text)
        if u.scheme.lower() != "tsubasa" or u.path or "@" not in u.netloc:
            raise Invalid("Expected tsubasa://password@host:port#name.")
        auth, endpoint = u.netloc.rsplit("@", 1)
        if "@" in auth: raise Invalid("Escape the @ inside the password as %40.")
        pw = unquote(auth, errors="strict")
        host, pn = u.hostname, u.port
        if not host or pn is None or not (1 <= pn <= 65535) or not pw:
            raise Invalid("Explicit host, port and password are required.")
        if any(ord(c) < 32 or ord(c) == 127 for c in pw):
            raise Invalid("Control characters are not supported in passwords.")
        if ":" in host:
            if "%" in host: raise Invalid("Scoped IPv6 is not supported.")
            endpoint = f"[{ipaddress.IPv6Address(host)}]:{pn}"
        else:
            host = host.encode("idna").decode("ascii")
            if len(host) > 253 or not all(re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?", v) for v in host.split(".")):
                raise Invalid("Invalid host.")
            endpoint = f"{host}:{pn}"
        q = parse_qsl(u.query, keep_blank_values=True, strict_parsing=True, errors="strict")
        if (len(dict(q)) != len(q) or
            any((k, v) not in (("transport", "udp"), ("obfs", "none")) for k, v in q)):
            raise Invalid("Only plain UDP links are supported; unsupported options are never stripped.")
        name = unquote(u.fragment, errors="strict") or "Tsubasa"
        if len(name) > 128 or any(not c.isprintable() for c in name):
            raise Invalid("Invalid node display name.")
    except (ValueError, UnicodeError):
        raise Invalid("Invalid share-link encoding, host or port.") from None
    return endpoint, pw, name


def read_secret():
    if sys.stdin.isatty():
        # getpass normally falls back to an echoing terminal when it cannot hide input.
        with warnings.catch_warnings():
            warnings.simplefilter("error", getpass.GetPassWarning)
            try: return getpass.getpass("Tsubasa link (hidden): ")
            except getpass.GetPassWarning: raise Invalid("No secure terminal input; use a protected input stream.") from None
    buf = sys.stdin.buffer.read(8193)
    if len(buf) > 8192: raise Invalid("Input is too long.")
    try: return buf.decode("utf-8")
    except UnicodeError: raise Invalid("Expected UTF-8.") from None


def node_yaml(name, port):
    return json.dumps({"proxies": [{"name": name, "type": "socks5", "server": "127.0.0.1",
                                    "port": port, "udp": False}]}, ensure_ascii=False, indent=2) + "\n"


def write_import(path, body):
    try:
        with path.open("x", encoding="utf-8") as f: f.write(body)
    except FileExistsError:
        # Never replace another profile or write through an existing symlink.
        if path.is_symlink() or not path.is_file() or path.stat().st_size > 8192 or path.read_text(encoding="utf-8") != body:
            raise Invalid("The output path is already in use; choose a new path.") from None


def windows_private_temp():
    """Python 3.13 mkdir(0700) sets a private DACL; only trust local ACL volumes."""
    import ctypes
    from ctypes import wintypes
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    root = ctypes.create_unicode_buffer(32768)
    flags = wintypes.DWORD()
    temp = tempfile.gettempdir()
    ok = (k.GetVolumePathNameW(ctypes.c_wchar_p(temp), root, len(root))
          and k.GetDriveTypeW(root) == 3
          and k.GetVolumeInformationW(root, None, 0, None, None, ctypes.byref(flags), None, 0)
          and flags.value & 8)
    return bool(ok)


def owns_listener(pid, port):
    """Check *this child's* bound socket before advertising a shareable profile."""
    try:
        if sys.platform.startswith("linux"):
            fds = Path(f"/proc/{pid}/fd")
            inodes = set()
            for f in fds.iterdir():
                try: inodes.add(os.readlink(f))
                except FileNotFoundError: continue
            target = f"0100007F:{port:04X}"
            rows = Path(f"/proc/{pid}/net/tcp").read_text().splitlines()[1:]
            return any(len(c) > 9 and c[1] == target and c[3] == "0A" and
                       f"socket:[{c[9]}]" in inodes for c in (r.split() for r in rows))
        if os.name == "nt":
            ps = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
            query = (f"$ErrorActionPreference='Stop'; $p=@(Get-NetTCPConnection -State Listen "
                     f"-LocalAddress 127.0.0.1 -LocalPort {port} | Select-Object -ExpandProperty OwningProcess); "
                     f"if ($p.Count -eq 1 -and $p[0] -eq {pid}) {{exit 0}};exit 1")
            return subprocess.run([str(ps),"-NoProfile","-NonInteractive","-Command",query],
                                  stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,
                                  timeout=6,check=False).returncode == 0
        if sys.platform == "darwin":
            return subprocess.run(["/usr/sbin/lsof","-nP","-a","-p",str(pid),
                                   "-iTCP@127.0.0.1:"+str(port),"-sTCP:LISTEN"],
                                  stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,
                                  timeout=4,check=False).returncode == 0
    except (OSError,KeyError,subprocess.TimeoutExpired):
        pass
    return False


def serve(executable, port, output, link):
    if os.name == "nt" and sys.version_info < (3, 13):
        raise Invalid("Windows needs Python 3.13+ for owner-only temporary directory protection.")
    if os.name == "nt" and not windows_private_temp():
        raise Invalid("Windows requires a local temporary volume with persistent access controls.")
    if not executable.is_absolute() or not executable.is_file():
        raise Invalid("Provide an absolute path to your own trusted Yamabiko executable.")
    if not 1024 <= port <= 65535:
        raise Invalid("Choose an unused local port from 1024 through 65535.")
    server, pw, name = parse_link(link)
    with socket.socket() as check:
        if os.name=="nt": check.setsockopt(socket.SOL_SOCKET,socket.SO_EXCLUSIVEADDRUSE,1)
        try: check.bind(("127.0.0.1", port))
        except OSError: raise Invalid("This local port is already in use.") from None
    env = dict(os.environ)
    env.pop("TSUBASA_PASSWORD", None)
    # A per-process private config, not a secret in an argument/environment or the import file.
    with tempfile.TemporaryDirectory(prefix="routa-tsubasa-") as base:
        folder = Path(base)
        cfg = folder / "yamabiko.toml"
        with os.fdopen(os.open(cfg, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w",encoding="utf-8") as f:
            f.write("server = " + json.dumps(server, ensure_ascii=False) + "\npassword = " + json.dumps(pw,ensure_ascii=False)
                    + f'\nsocks-listen = "127.0.0.1:{port}"\n')
        proc = subprocess.Popen([str(executable), "-config", str(cfg)], cwd=folder, env=env,
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            due = time.monotonic() + 15
            while time.monotonic() < due:
                if proc.poll() is not None: raise Invalid("Yamabiko exited before the local SOCKS listener was ready.")
                try:
                    with socket.create_connection(("127.0.0.1",port),0.4) as probe:
                        probe.sendall(b"\x05\x01\x00")
                        with probe.makefile("rb") as r:
                            if r.read(2) != b"\x05\x00": raise Invalid("Port is not a compatible SOCKS5 listener.")
                    break
                except OSError: time.sleep(.15)
            else: raise Invalid("Timed out waiting for the local SOCKS5 listener.")
            if proc.poll() is not None or not owns_listener(proc.pid,port):
                raise Invalid("Could not verify that this Yamabiko owns the listener; no node was published.")
            write_import(output, node_yaml(name,port))
            print(f"Ready for Routa > Nodes > Import YAML: {output} (local listener only; upstream not tested).", flush=True)
            proc.wait()
            raise Invalid("Yamabiko stopped; restart the bridge to use this node.")
        finally:
            if proc.poll() is None:
                proc.terminate()
                try: proc.wait(timeout=4)
                except subprocess.TimeoutExpired: proc.kill(); proc.wait()


def main():
    class SafeParser(argparse.ArgumentParser):
        def error(self, message):
            self.exit(2,"Invalid arguments. Use --help; paste the link only at the hidden prompt.\n")
    p=SafeParser(description=__doc__,allow_abbrev=False)
    p.add_argument("--yamabiko",type=Path,required=True)
    p.add_argument("--port",type=int,required=True)
    p.add_argument("--out",type=Path,required=True,help="shareable password-free YAML for Routa")
    a=p.parse_args()
    def stop(_s,_f): raise KeyboardInterrupt
    if hasattr(signal,"SIGTERM"): signal.signal(signal.SIGTERM,stop)
    try: serve(a.yamabiko,a.port,a.out,read_secret())
    except KeyboardInterrupt: return 0
    except Invalid as e: print(str(e),file=sys.stderr); return 2
    except (OSError, UnicodeError, EOFError): print("File or process operation failed; check the executable and output path.",file=sys.stderr); return 2
    return 0


if __name__=="__main__": sys.exit(main())
