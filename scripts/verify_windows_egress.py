"""Check Windows DNS grant evidence and optional HTTPS qualification output."""

import argparse
from collections import Counter
from ipaddress import ip_address
import json
from pathlib import Path
import re
import struct
import subprocess


def check(condition, message):
    if not condition:
        raise ValueError(message)


def packets(trace, targets):
    # PktMon can label native Wi-Fi frames as Ethernet. Read the link header
    # explicitly and keep just the fields needed to check this fixture.
    raw = subprocess.check_output([
        "tshark", "-n", "-r", str(trace), "-T", "jsonraw", "-j", "frame",
    ])
    for record in json.loads(raw):
        frame = bytes.fromhex(record["_source"]["layers"]["frame_raw"][0])
        # PktMon includes either Ethernet or Wi-Fi with LLC/SNAP.
        if frame[12:14] in (b"\x08\x00", b"\x86\xdd"):
            start = 14
        else:
            start = frame.index(b"\xaa\xaa\x03\0\0\0") + 8
        ip = frame[start:]
        if ip[0] >> 4 == 6:
            proto, offset = ip[6], 40
            length = int.from_bytes(ip[4:6], "big")
            addresses = ip[8:24], ip[24:40]
        else:
            check(ip[0] == 0x45, "Expected IPv4 without options or IPv6")
            proto, offset = ip[9], 20
            length = int.from_bytes(ip[2:4], "big") - offset
            addresses = ip[12:16], ip[16:20]
        transport = ip[offset:]
        check(len(transport) >= 14, "Capture truncated before the transport header")
        src, dst = struct.unpack_from("!HH", transport)
        check((src == 53) != (dst == 53), "Expected a DNS-only trace")
        outbound = dst == 53
        address = ip_address(addresses[1 if outbound else 0])
        peer = targets[address]
        port = src if outbound else dst
        if proto == 17:
            txid = transport[8:10].hex()
            # Background DNS requests use the same server. Reserve all
            # three test ID ranges, including every direct attempt.
            if txid[:2] in ("b1", "c1", "d1"):
                yield [peer, "udp", outbound, port, txid, length - 8]
        else:
            check(proto == 6, "Unexpected transport")
            size = length - 4 * (transport[12] >> 4)
            if transport[13] & 2:
                yield [peer, "syn", outbound, port, "", 0]
            if size:
                yield [peer, "tcp", outbound, port, "", size]


def verify(output, events):
    # The fixture runs serially. Match the complete order, including both
    # positive controls, and pair each transfer with a reply on its socket.
    routes = [("lan", "tcp"), ("lan", "udp"), ("internet", "tcp"), ("internet", "udp")]
    expected = []
    lines = iter(output.splitlines())

    def record(peer, proto, txid):
        if proto == "tcp":
            expected.extend([(peer, "syn", ""), (peer, "tcp", "")])
        else:
            expected.append((peer, "udp", txid))

    for stage in range(-1, 7):
        if stage == 5:
            check(next(lines) == "Revoked launch refused", "Missing withdrawal")
        for index, (peer, proto) in enumerate(routes):
            line = next(lines)
            if stage in (-1, 6):
                txid = "c100" if stage == -1 else "c101"
                check(line.startswith(f"Host control {txid} {peer} {proto.title()} "),
                      "Missing host control")
                record(peer, proto, txid)
                continue
            allowed = index < stage < 5
            prefix = f"Stage {stage} network.{proto}.{peer} broker={str(allowed).lower()} direct="
            check(line.startswith(prefix), f"Unexpected grant result for {prefix}")
            direct = line[len(prefix):]
            check(direct == "WSAEACCES" if proto == "tcp" else
                  direct == "queued 29" or direct.startswith("failed "), "Missing direct attempt")
            if allowed:
                record(peer, proto, f"b1{stage:02x}")

    check(list(lines) == ["Check adapter traffic before accepting DNS egress results."],
          "Incomplete fixture")
    observed = []
    pending = Counter()
    for peer, kind, outbound, port, txid, size in events:
        key = peer, kind, port, txid
        if outbound:
            check(size == {"syn": 0, "tcp": 31, "udp": 29}[kind], "Unexpected payload length")
            observed.append((peer, kind, txid))
            pending[key] += 1
        else:
            check(pending[key] and (size == 0 if kind == "syn" else size >= 29),
                  "Unmatched or incomplete reply")
            pending[key] -= 1
    check(observed == expected, "Unexpected or missing adapter traffic")
    check(not any(pending.values()), "Missing replies")


def verify_https(output):
    check("test result: ok. 1 passed; 0 failed; 0 ignored;" in output, "Missing HTTPS test")
    check(output.count("Withdrawal refused launch") == 1, "Missing HTTPS revocation")
    controls = re.findall(r"Control (\S+:443) TLSv1_[23] HTTP 200", output)
    check(len(controls) == 4 and controls[:2] == controls[2:] and controls[0] == "[::1]:443",
          "Missing HTTPS control or different endpoints")
    check(ip_address(controls[1][:-4]).is_global, "Expected a public HTTPS address")
    rows = re.findall(r"^Stage (\d+) (\S+) direct=(\S+) broker=(.+)$", output, re.M)
    check(len(rows) == 8, "Incomplete HTTPS trial")
    for i, (phase, address, direct, broker) in enumerate(rows):
        stage, index = divmod(i, 2)
        check(int(phase) == stage and address == controls[index], "Unexpected HTTPS destination")
        check(direct == "WSAEACCES" or (index == 0 and direct == "timeout"),
              "Unexpected direct HTTPS result")
        if index < stage < 3:
            check(re.fullmatch(r"TLSv1_[23] HTTP 200", broker), "Missing verified HTTPS reply")
        else:
            check(broker == ("denied" if stage == 1 else "withheld"), "Expected HTTPS denial")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("trace", type=Path, help="PktMon .pcapng or saved .json events")
    parser.add_argument("--save-events", type=Path)
    parser.add_argument("--https", type=Path, help="Output of appcontainer_https_permissions")
    args = parser.parse_args()
    output = args.output.read_text(encoding="utf-8")
    if args.trace.suffix == ".json":
        events = json.loads(args.trace.read_text(encoding="utf-8"))
    else:
        targets = {ip_address(ip.strip("[]").split("%")[0]): peer for peer, ip in re.findall(
            r"Host control c100 (lan|internet) Tcp (\S+):53 ", output)}
        check(len(targets) == 2, "Expected two DNS targets")
        events = list(packets(args.trace, targets))
    verify(output, events)
    if args.https:
        verify_https(args.https.read_text(encoding="utf-8"))
        print("Verified port 443 grants, responses and withdrawal.")
    if args.save_events:
        args.save_events.write_text(json.dumps(events, indent=2) + "\n", encoding="utf-8")
    print("Verified LAN and Internet TCP and UDP grants, direct denials and withdrawal.")
