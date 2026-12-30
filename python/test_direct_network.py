import os
from pathlib import Path
import socket
import struct
import unittest
from unittest.mock import Mock, patch

from backend.direct_network import _configure_node, _interface_address, _route_socket, enable_direct_network


class DirectNetworkTest(unittest.TestCase):
    def test_explicit_v4_interface_uses_network_order(self):
        for host in ("www.example.org", "192.0.2.1"):
            sock = Mock(family=socket.AF_INET)
            _route_socket(sock, (host, 443), 513)
            sock.setsockopt.assert_called_once_with(socket.IPPROTO_IP, 31, struct.pack("!I", 513))

    def test_ipv6_uses_host_order(self):
        sock = Mock(family=socket.AF_INET6)
        _route_socket(sock, ("2001:db8::1", 443, 0, 0), 513)
        sock.setsockopt.assert_called_once_with(socket.IPPROTO_IPV6, 31, 513)

    def test_local_playback_and_callbacks_remain_local(self):
        for host in ("localhost", "127.0.0.1", "127.0.0.2", "::1", "::ffff:127.0.0.1"):
            sock = Mock(family=socket.AF_INET6 if ":" in host else socket.AF_INET)
            _route_socket(sock, (host, 80), 8)
            sock.setsockopt.assert_not_called()

    def test_address_probe_uses_ipv6_interface_without_sending_data(self):
        sock = Mock(family=socket.AF_INET6)
        sock.getsockname.return_value = ("2001:db8::35", 42000, 0, 0)
        context = Mock()
        context.__enter__ = Mock(return_value=sock)
        context.__exit__ = Mock(return_value=False)
        with patch("backend.direct_network.socket.socket", return_value=context) as factory:
            self.assertEqual(_interface_address(513, socket.AF_INET6), "2001:db8::35")
        factory.assert_called_once_with(socket.AF_INET6, socket.SOCK_DGRAM)
        sock.setsockopt.assert_called_once_with(socket.IPPROTO_IPV6, 31, 513)
        sock.connect.assert_called_once_with(("2001:db8::1", 9))
        sock.send.assert_not_called()
        sock.sendto.assert_not_called()

    def test_node_environment_retains_other_flags_and_deduplicates_preload(self):
        preload = Path(__file__).with_name("backend").joinpath("direct_network.cjs").resolve().as_posix()
        original_options = "--max-http-header-size=131072"
        with patch.dict(os.environ, {"NODE_OPTIONS": original_options}, clear=True):
            with patch("backend.direct_network._interface_address", side_effect=[
                "192.0.2.35", "2001:db8::35", "192.0.2.36", OSError("no IPv6 route"),
            ]) as probe:
                _configure_node(513)
                self.assertEqual(os.environ["GOYMUSIC_NODE_IPV6"], "2001:db8::35")
                _configure_node(513)
            self.assertEqual(probe.call_args_list, [
                ((513, socket.AF_INET), {}), ((513, socket.AF_INET6), {}),
                ((513, socket.AF_INET), {}), ((513, socket.AF_INET6), {}),
            ])
            self.assertEqual(os.environ["GOYMUSIC_NODE_IPV4"], "192.0.2.36")
            self.assertNotIn("GOYMUSIC_NODE_IPV6", os.environ)
            self.assertEqual(os.environ["NODE_OPTIONS"], f'{original_options} --require="{preload}"')

    @patch("sys.platform", "win32")
    def test_bad_index_cannot_fall_back_to_default(self):
        for value in ("0", "-1", "16777216", "invalid"):
            with self.assertRaises(ValueError):
                enable_direct_network(value)
        sock = Mock(family=socket.AF_INET)
        sock.setsockopt.side_effect = OSError("no interface")
        with self.assertRaises(OSError):
            _route_socket(sock, ("192.0.2.1", 443), 8)
