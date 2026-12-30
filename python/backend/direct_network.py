"""Выбор исходящего интерфейса только для тестового процесса на Windows."""

import ipaddress
import os
from pathlib import Path
import socket
import struct
import sys


def _route_socket(sock, address, interface):
    if sock.family not in (socket.AF_INET, socket.AF_INET6):
        return
    host = address[0]
    if host == "localhost":
        return
    try:
        ip = ipaddress.ip_address(host)
    except ValueError:
        # При connect по имени адрес уже разрешен внутри CPython.
        pass
    else:
        if ip.version == 6 and ip.ipv4_mapped:
            ip = ip.ipv4_mapped
        if ip.is_loopback:
            return

    # Winsock принимает IPv4 IF_INDEX в сетевом порядке, IPv6 в порядке хоста.
    if sock.family == socket.AF_INET:
        sock.setsockopt(socket.IPPROTO_IP, getattr(socket, "IP_UNICAST_IF", 31), struct.pack("!I", interface))
    else:
        sock.setsockopt(socket.IPPROTO_IPV6, getattr(socket, "IPV6_UNICAST_IF", 31), interface)


def _interface_address(index, family):
    # Подключение UDP без send выбирает исходящий адрес без передачи данных.
    target = ("192.0.2.1" if family == socket.AF_INET else "2001:db8::1", 9)
    with socket.socket(family, socket.SOCK_DGRAM) as probe:
        _route_socket(probe, target, index)
        probe.connect(target)
        ip = ipaddress.ip_address(probe.getsockname()[0])
        if ip.is_unspecified or ip.is_loopback:
            raise OSError("Unusable address on selected interface")
        return str(ip)


def _configure_node(index):
    preload = Path(__file__).with_name("direct_network.cjs").resolve(strict=True)
    for family, key in ((socket.AF_INET, "GOYMUSIC_NODE_IPV4"), (socket.AF_INET6, "GOYMUSIC_NODE_IPV6")):
        try:
            os.environ[key] = _interface_address(index, family)
        except OSError:
            os.environ.pop(key, None)
    arg = f'--require="{preload.as_posix()}"'
    options = os.environ.get("NODE_OPTIONS", "")
    if arg not in options:
        os.environ["NODE_OPTIONS"] = f"{options} {arg}".strip()


def enable_direct_network(value):
    if sys.platform != "win32":
        raise RuntimeError("Direct network selection requires Windows")
    index = int(value)
    if not 0 < index < 1 << 24:
        raise ValueError("Invalid network interface index")
    socket.if_indextoname(index)
    _configure_node(index)

    def before_connect(event, args):
        if event == "socket.connect":
            _route_socket(args[0], args[1], index)

    # Один процесс обслуживает и каталог, и локальный прокси воспроизведения.
    os.environ["NO_PROXY"] = "*"
    sys.addaudithook(before_connect)
