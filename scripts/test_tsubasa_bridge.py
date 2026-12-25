import os
import socket
import subprocess
import sys
import pathlib
import tempfile
import unittest
import json
from tsubasa_bridge import Invalid,parse_link,node_yaml,write_import,owns_listener,windows_private_temp


class BridgeTests(unittest.TestCase):
    def test_current_share_link(self):
        self.assertEqual(parse_link("tsubasa://pw%3A1%40a@203.0.113.1:15300?transport=udp&obfs=none#%E4%B8%9C%E4%BA%AC"),("203.0.113.1:15300","pw:1@a","东京"))

    def test_default_and_ipv6(self):
        self.assertEqual(parse_link("tsubasa://x@[2001:db8::1]:54321"),("[2001:db8::1]:54321","x","Tsubasa"))

    def test_never_fall_back_or_echo(self):
        for tail in ("?transport=tcp","?transport=faketcp","?transport=udp&transport=udp","?look=quic&sni=x","?via=sample","?ip=10.1.0.2","?foo=bar","?obfs=tls","/extra","?sni=x","#%0a","?transport","?obfs="):
            with self.subTest(tail=tail),self.assertRaises(Invalid) as e: parse_link("tsubasa://private-token@host:1"+tail)
            self.assertNotIn("private-token",str(e.exception))

    def test_bad_uris_and_unicode(self):
        for text in ("https://a@host:1","tsubasa://host:1","tsubasa://%00@host:2","tsubasa://x@host:0","tsubasa://x@host:123456","tsubasa://a@x@y:1","tsubasa://x@a_b:12","tsubasa://%ff@host:1","tsubasa://p%u1239@h:10","tsubasa://x@h:1\nother"):
            with self.subTest(text=text),self.assertRaises(Invalid): parse_link(text)

    def test_output_is_a_single_local_tcp_proxy(self):
        val=json.loads(node_yaml('a "quoted" name',30698))
        self.assertEqual(val,{"proxies":[{"name":'a "quoted" name',"type":"socks5","server":"127.0.0.1","port":30698,"udp":False}]})

    def test_do_not_clobber(self):
        with tempfile.TemporaryDirectory() as t:
            p=pathlib.Path(t)/"import.yaml"
            write_import(p,"one");write_import(p,"one")
            with self.assertRaises(Invalid):write_import(p,"two")
            self.assertEqual(p.read_text(),"one")

    def test_invalid_arguments_never_echo_credentials(self):
        script=pathlib.Path(__file__).with_name("tsubasa_bridge.py")
        canary="private-test-canary"
        base=["--port","21081","--yamabiko","/unused","--out","no-file"]
        for args in (base+["tsubasa://"+canary+"@host:123"],["--yam",canary],["--port",canary]):
            with self.subTest(args=args):
                r=subprocess.run([sys.executable,str(script),*args],input="",text=True,capture_output=True)
                self.assertEqual(r.returncode,2)
                self.assertNotIn(canary,r.stdout+r.stderr)

    @unittest.skipUnless(os.name=="nt" or sys.platform.startswith("linux") or sys.platform=="darwin","unsupported socket ownership platform")
    def test_only_accept_own_listener(self):
        with socket.socket() as s:
            s.bind(("127.0.0.1",0)); s.listen(1); port=s.getsockname()[1]
            self.assertTrue(owns_listener(os.getpid(),port))
            self.assertFalse(owns_listener(os.getppid(),port))

    @unittest.skipUnless(os.name=="nt","Windows fixed-volume ACL guard")
    def test_windows_temp_supports_persistent_acls(self):
        self.assertTrue(windows_private_temp(), "CI temporary storage must be local and support persistent ACLs")

if __name__=="__main__": unittest.main()
