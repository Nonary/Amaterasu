"""Check the output of qualify_windows_plugins.ps1. Run with FFmpeg available."""

import argparse
import csv
import json
from math import ceil
from pathlib import Path
from statistics import fmean, median
import subprocess

ROUTES = ["builtin", "user", "admin", "root"]
METRICS = ["pointer", "stick", "stereo_5ms", "worker_stick", "worker_feedback"]


def check(test, message):
    if not test:
        raise ValueError(message)


def check_frames(path):
    for index in range(2):
        source = path / f"frame-{index}.h264"
        rgb = subprocess.check_output([
            "ffmpeg", "-v", "error", "-xerror", "-i", str(source),
            "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-",
        ])
        check(len(rgb) == 320 * 180 * 3, f"Missing or incomplete picture in {source}")
        check(min(rgb[::3]) >= 122 and max(rgb[::3]) <= 134
              and max(rgb[1::3]) <= 6 and max(rgb[2::3]) <= 6,
              f"Unexpected color in {source}")
    check_region(path, "encoder-policy", ("baseline", "approved"), 96, 48)


def check_region(path, prefix, modes, width, height):
    reference, approved = (subprocess.check_output([
        "ffmpeg", "-v", "error", "-xerror", "-i", str(path / f"{prefix}-{mode}.h264"),
        "-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", "-",
    ]) for mode in modes)
    check(len(reference) == len(approved) == 320 * 180, f"Incomplete frames for {prefix}")
    check(any(reference[i] != approved[i] for y in range(height) for i in range(320*y, 320*y + width)),
          f"No decoded pixel change in the approved {prefix} region")


def source_lease(text):
    accepted = "Windows source lease accepted synthetic input on an eligible desktop and retired queued output."
    denied = "Windows source lease denied an ineligible session or desktop. Interactive positive case untested."
    check(text.count(accepted) + text.count(denied) == 1, "Missing or inconsistent source admission evidence")
    return "eligible synthetic source and retirement" if accepted in text else "denial only, interactive positive case untested"


def record(path, name, prefix):
    text = (path / f"{name}.out").read_text(encoding="utf-8")
    check(text.count(prefix) == 1 and "test result: ok. 1 passed; 0 failed; 0 ignored;" in text,
          f"Missing or failed trial {name}")
    return json.loads(text.split(prefix)[1].splitlines()[0])


def p99(values):
    data = sorted(values)
    return data[ceil(len(data) * .99) - 1]


def performance(path, privileged):
    # Keep each control with its candidate. Never pool events across runs.
    rows = {}

    def add(key, off, on, batch=1):
        rows.setdefault(key, []).append((p99(off) / batch, p99(on) / batch))

    for i in range(5):
        trial = record(path, f"processing-{i}", "PROCESSING ")
        check(trial["active_workers"] == 1 and trial["backend"] == "appcontainer"
              and trial["debug_assertions"] is False, "Expected a live AppContainer release run")
        check(trial["columns"] == METRICS and trial["batch"] == [64, 64, 16, 1, 1]
              and trial["warmup"] == 128 and trial["samples"] == 2048
              and len(trial["play_setup_ns"]) == 128, "Unexpected processing workload")
        add("PLAY", *zip(*trial["play_setup_ns"], strict=True))
        for phase in ("enabled_ns", "revoked_ns"):
            pairs = trial[phase]
            check(len(pairs) == 2048, f"Truncated {phase} trial {i}")
            off, on = zip(*pairs, strict=True)
            for j, name in enumerate(METRICS):
                add(f"{phase}/{name}", [row[j] for row in off], [row[j] for row in on],
                    trial["batch"][j])
        if privileged:
            mixed = record(path, f"mixed-{i}", "MIXED_TIMINGS ")
            check(mixed["columns"] == ROUTES and len(mixed["prepare_ns"]) == 512,
                  f"Unexpected session workload in trial {i}")
            calls = list(zip(*mixed["prepare_ns"], strict=True))
            check(len(calls) == 4, "Expected four prepare routes")
            for j in range(1, 4):
                add(f"prepare/{ROUTES[j]}", calls[0], calls[j])
        layers = {}
        for depth in (0, 1, 3):
            with (path / f"layers-{i}-{depth}.out").open(encoding="utf-8") as file:
                samples = list(csv.DictReader(file))
            check(len(samples) == 15000 and all(
                int(row["hooks_per_stage"]) == depth and int(row["iteration"]) == n
                for n, row in enumerate(samples, 1)), "Unexpected hook samples")
            layers[depth] = [int(row["elapsed_ns"]) for row in samples]
        for depth in (1, 3):
            add(f"layers/{depth}", layers[0], layers[depth])
    return {
        key: {
            "baseline_p99_us": median(a for a, _ in pairs) / 1000,
            "candidate_p99_us": median(b for _, b in pairs) / 1000,
            "mean_paired_change_us": fmean(b - a for a, b in pairs) / 1000,
        }
        for key, pairs in rows.items()
    }


def verify(path, isolation_only=False):
    report = json.loads((path / "report.json").read_text(encoding="utf-8"))
    check(report.get("isolation_only", False) is isolation_only, "Unexpected qualification scope")
    check(report["state"] == "passed" and report["results"]
          and all(r["passed"] and r["exit_code"] == 0 for r in report["results"]),
          "Incomplete or failed test suite")
    privileged = report["mode"] in ("Elevated", "System")
    names = {r["test"] for r in report["results"]}
    if not isolation_only and "processing-0" in names:
        expected = {f"{tag}-{i}" for i in range(5) for tag in ("processing", "trace")}
        expected.update(f"layers-{i}-{depth}" for i in range(5) for depth in (0, 1, 3))
        if privileged:
            expected.update(f"mixed-{i}" for i in range(5))
        check(names == expected, "Incomplete benchmark")
        return performance(path, privileged)
    expected = {"sdk", "interfaces", "launcher", "user", "admin", "session",
                "frame", "encoder", "clients", "endpoints", "controls", "audio", "peers", "selectors",
                "combinations", "broker", "grants"}
    expected.update({"fulltrust", "native", "coexistence"} if privileged else {"refused"})
    if report.get("trusted_session_comparison"):
        check(not privileged and not isolation_only, "Unexpected trusted session comparison")
        expected.add("portable")
    if report.get("trusted_x264_comparison"):
        check(not privileged and not isolation_only, "Unexpected trusted x264 comparison")
        expected.add("x264")
    isolation = {"broker", "grants", "launcher", "user"}
    check(names == (isolation if isolation_only else expected), "Incomplete qualification")
    phases = [line for line in (path / "user.out").read_text(encoding="utf-8").splitlines()
              if line.startswith("Verified v3 grants ")]
    check(phases == [
        "Verified v3 grants " + " ".join(
            f"{name}={str(index < count).lower()}"
            for index, name in enumerate(("read", "write", "tcp", "udp")))
        for count in (0, 1, 2, 3, 4, 0)
    ], "Missing or unexpected file and network grants")
    evidence = {
        "clients": ["approved_client_roles_drive_discovery_permissions_and_session_menu",
                    "all_signed_stages_match_trusted_request_outcomes",
                    "signed_device_policy_changes_effective_access",
                    "signed_text_service_confines_desktop_operations"],
        "portable": ["signed_portable_session_libraries_match_native_and_recheck_each_operation",
                     "signed_portable_session_libraries_versioned_peer_call_and_live_withdrawal",
                     "Portable C library matched trusted stick and rumble effects",
                     "changed encoder preference, withdrawn import withheld, independent haptics retained."],
        "x264": ["signed_cpu_encoder_matches_same_executable_and_rechecks_approval", "Signed x264 CPU worker matched the same executable"],
        "encoder": ["signed_encoder_authority_independent_reports_and_live_withdrawal",
                    "signed_capture_metadata_tracks_only_live_play_source_and_revocation",
                    "Verified signed encoder hints and matching metadata with appcontainer."],
        "user": ["Signed v3 file and network grant sequence and withdrawal passed.",
                 "windows sandbox denied ambient file and network access"],
        "launcher": ["native_job_inherits_only_selected_pipes_and_cleans_up",
                     "revocation_during_staging_never_resumes_the_child"],
        "grants": ["Signed file and network consent, delivery, deployment denial and read-only use passed.",
                   "Locally approved Admin delivered UDP with TCP withheld.",
                   "Named UDP/TCP grants, caller scope, recovery, revocation and AppContainer isolation passed."],
        "broker": ["retirement_unblocks_tcp_write_without_affecting_another_worker",
                   "old_combined_approval_requires_new_consent_but_single_grant_stays_active"],
        "endpoints": ["signed_endpoint_plans_apply_channel_curves_and_withdraw_together",
                      "signed_endpoint_plans_bind_client_and_seat_at_each_play",
                      "signed_endpoint_plans_follow_approval_and_play_lifetime",
                      "signed_endpoint_plans_respect_slot_and_operation_scope",
                      "signed_endpoint_plans_keep_launch_optional_and_bound_to_the_reviewed_scope"],
    }
    for label, markers in evidence.items():
        if label not in names:
            continue
        output = (path / f"{label}.out").read_text(encoding="utf-8")
        check(all(marker in output for marker in markers), f"Missing {label} evidence")
        if label not in {"grants", "user"}:
            check("test result: ok." in output and "0 failed; 0 ignored;" in output,
                  f"Failed or skipped {label} tests")
    if isolation_only:
        return {"mode": report["mode"], "passed": sorted(names), "grant_checks": phases}
    audio = (path / "audio.out").read_text(encoding="utf-8")
    check("channel_curve_matches_a_reference_encoder_through_withdrawal" in audio
          and "test result: ok. 5 passed; 0 failed; 0 ignored;" in audio, "Incomplete Opus tests")
    check_frames(path)
    summary = {"mode": report["mode"], "passed": sorted(names), "decoded_pictures": 4}
    if "x264" in names:
        check_region(path, "isolated-x264", ("plain", "regions"), 160, 90)
        summary["decoded_pictures"] += 2
        summary["desktop_admission"] = source_lease((path / "x264.out").read_text(encoding="utf-8"))
    return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--isolation-only", action="store_true")
    args = parser.parse_args()
    print(json.dumps(verify(args.directory, args.isolation_only), indent=2))
