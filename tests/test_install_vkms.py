"""Offline tests of the standalone VKMS upgrade guard and rollback.

The installer is sourced without invoking main; every filesystem path and
system command used below is a temporary fixture or a shell function.
"""

import hashlib
import os
from pathlib import Path
import subprocess
import tarfile
import time
import tempfile
import unittest


INSTALLER = Path(__file__).resolve().parents[1] / "packaging/linux/install-vkms"
REVISION = "40ae76f0bd2ee773379ee6c6bab2a29fa51b7933"
OLD = "1.5.0.vibeshine2.40ae76f0.next-frame2"
NEW = "1.5.0.vibeshine2.40ae76f0.next.frame3"


class StandaloneUpgrade(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        for path in ("sys/module", "src", "dkms/vibeshine-drm", "modules"):
            (self.root / path).mkdir(parents=True)
        self.old_source = self.root / "src" / f"vibeshine-drm-{OLD}"
        self.current = self.root / "src" / f"vibeshine-drm-{NEW}"

    def old_install(self):
        self.old_source.mkdir()
        (self.old_source / ".vibeshine2-source-commit").write_text(REVISION + "\n")
        (self.root / "dkms/vibeshine-drm" / OLD).mkdir()
        (self.root / "modules/vibeshine_drm.ko").write_text(OLD)

    def invoke(self, body, **values):
        env = {**os.environ, "FIXTURE": str(self.root), "INSTALLER": str(INSTALLER), **values}
        return subprocess.run(
            ["bash", "-c", 'source "$INSTALLER"\n' + body],
            env=env, text=True, capture_output=True, check=False,
        )

    def guard(self, upgrade):
        return self.invoke(
            'modinfo() { cat "$3"; }\n'
            'systemctl() { printf "%s\\n" not-found; }\n'
            f'refuse_foreign_installation "$FIXTURE/src/vibeshine-drm-{NEW}" {upgrade} '
            '"$FIXTURE/sys" "$FIXTURE/src" "$FIXTURE/dkms" "$FIXTURE/modules"\n'
        )

    def test_fresh_install_and_explicit_previous_upgrade(self):
        self.assertEqual(self.guard(0).returncode, 0)
        self.old_install()
        self.assertNotEqual(self.guard(0).returncode, 0)
        self.assertEqual(self.guard(1).returncode, 0)

    def test_archive_only_when_previous_source_is_idle(self):
        self.old_install()
        registration = self.root / "dkms/vibeshine-drm" / OLD
        (registration / "source").symlink_to(self.old_source)
        expected = self.root / "work" / self.old_source.name
        expected.mkdir(parents=True)
        (expected / ".vibeshine2-source-commit").write_text(REVISION + "\n")
        body = """
dkms() {
    case "$1" in
        status) echo "vibeshine-drm/$previous_version, $STATUS" ;;
        remove)
            [[ $* == "remove -m vibeshine-drm -v $previous_version -k test-kernel" ]] || return 1
            unlink "$FIXTURE/dkms/vibeshine-drm/$previous_version/source"
            rmdir "$FIXTURE/dkms/vibeshine-drm/$previous_version"
            ;;
        *) return 1 ;;
    esac
}
archive_idle_previous_source test-kernel "$FIXTURE/work" "$FIXTURE/src" "$FIXTURE/dkms"
"""
        active = self.invoke(body, STATUS=f"other, {os.uname().machine}: installed")
        self.assertEqual(active.returncode, 0, active.stderr)
        self.assertIn("retained", active.stderr)
        self.assertTrue(self.old_source.is_dir())
        idle = self.invoke(body, STATUS=f"test-kernel, {os.uname().machine}: built")
        self.assertEqual(idle.returncode, 0, idle.stderr)
        self.assertFalse(self.old_source.exists())
        archived = list((self.root / "src").glob(f"vibeshine2.retired.*/{self.old_source.name}"))
        self.assertEqual(len(archived), 1)
        self.assertEqual((archived[0] / ".vibeshine2-source-commit").read_text(), REVISION + "\n")

    def test_rejects_loaded_module_and_foreign_installation(self):
        self.old_install()
        loaded = self.root / "sys/module/vibeshine_drm"
        loaded.mkdir()
        (loaded / "version").write_text(OLD)
        self.assertIn("module is loaded", self.guard(1).stderr)
        (loaded / "version").unlink()
        loaded.rmdir()
        (self.root / "dkms/vibeshine-drm/foreign").mkdir()
        self.assertIn("existing Vibeshine DRM installation", self.guard(1).stderr)

    def test_rejects_foreign_module_and_unverified_previous_source(self):
        self.old_install()
        (self.root / "modules/vibeshine_drm.ko").write_text("foreign")
        self.assertIn("different Vibeshine DRM module", self.guard(1).stderr)
        (self.root / "modules/vibeshine_drm.ko").write_text(OLD)
        (self.old_source / ".vibeshine2-source-commit").write_text("other")
        self.assertIn("unexpected identity", self.guard(1).stderr)

    def test_rejects_symlinked_previous_source(self):
        self.old_install()
        actual = self.root / "some-other-source"
        self.old_source.rename(actual)
        self.old_source.symlink_to(actual, target_is_directory=True)
        self.assertIn("unexpected identity", self.guard(1).stderr)

    def test_rejects_writable_previous_source(self):
        self.old_install()
        (self.old_source / "unsafe.c").write_text("fixture")
        (self.old_source / "unsafe.c").chmod(0o666)
        expected = self.root / "expected"
        expected.mkdir()
        body = 'verify_previous_source "$FIXTURE/src/vibeshine-drm-' + OLD + '" "$FIXTURE/expected"'
        self.assertIn("unsafe ownership or permissions", self.invoke(body).stderr)

    def test_reconstructed_old_source_must_match(self):
        self.old_install()
        expected = self.root / "expected"
        expected.mkdir()
        (expected / ".vibeshine2-source-commit").write_text(REVISION + "\n")
        body = 'verify_previous_source "$FIXTURE/src/vibeshine-drm-' + OLD + '" "$FIXTURE/expected"'
        self.assertEqual(self.invoke(body).returncode, 0)
        (self.old_source / "changed.c").write_text("changed")
        self.assertIn("differ from the pinned package", self.invoke(body).stderr)

    def test_staging_reconstructs_both_pinned_source_versions(self):
        source = self.root / "source"
        driver = source / "linux/vibeshine-drm"
        driver.mkdir(parents=True)
        (driver / "driver.c").write_text("original\n")
        (driver / "dkms.conf.in").write_text("version=@PROJECT_VERSION_NUMERIC@\n")
        (source / "LICENSE").write_text("fixture\n")
        (source / "linux/vkms_peercred.cpp").write_text("fixture\n")
        helpers = source / "linux/packaging"
        helpers.mkdir()
        (helpers / "vibeshine-vkms").write_text("original\n")
        with tarfile.open(self.root / "fixture.tar.gz", "w:gz") as archive:
            archive.add(source, arcname="fixture")
        patches = self.root / "patches"
        patches.mkdir()
        (patches / "vkms-next-frame.patch").write_text(
            "--- a/driver.c\n+++ b/driver.c\n@@ -1 +1 @@\n-original\n+leased\n"
        )
        (patches / "vkms-frame-gamma.patch").write_text(
            "--- a/driver.c\n+++ b/driver.c\n@@ -1 +1 @@\n-leased\n+calibrated\n"
        )
        (patches / "vkms-drm-compat.patch").write_text(
            "--- a/driver.c\n+++ b/driver.c\n@@ -1 +1 @@\n-calibrated\n+compatible\n"
        )
        (patches / "vkms-managed-lease.patch").write_text(
            "--- a/vibeshine-vkms\n+++ b/vibeshine-vkms\n@@ -1 +1 @@\n-original\n+managed\n"
        )
        (patches / "vkms-capture-epoch.patch").write_text(
            "--- a/packaging/vibeshine-vkms\n+++ b/packaging/vibeshine-vkms\n@@ -1 +1 @@\n-managed\n+stamped\n"
        )
        work = self.root / "work"
        work.mkdir()
        stub = '''curl() {
    while [[ $# -gt 0 ]]; do
        if [[ $1 == -o ]]; then cp "$FIXTURE/fixture.tar.gz" "$2"; return; fi
        shift
    done
    return 1
}
c++() { local last; for last in "$@"; do :; done; touch "$last"; }
archive_sha=$(sha256sum "$FIXTURE/fixture.tar.gz" | cut -d' ' -f1)
patch_sha=$(sha256sum "$FIXTURE/patches/vkms-next-frame.patch" | cut -d' ' -f1)
drm_patch_sha=$(sha256sum "$FIXTURE/patches/vkms-drm-compat.patch" | cut -d' ' -f1)
frame_gamma_patch_sha=$(sha256sum "$FIXTURE/patches/vkms-frame-gamma.patch" | cut -d' ' -f1)
managed_lease_patch_sha=$(sha256sum "$FIXTURE/patches/vkms-managed-lease.patch" | cut -d' ' -f1)
capture_epoch_patch_sha=$(sha256sum "$FIXTURE/patches/vkms-capture-epoch.patch" | cut -d' ' -f1)
stage "$FIXTURE/work" "$FIXTURE/patches" 1
'''
        result = self.invoke(stub)
        self.assertEqual(result.returncode, 0, result.stderr)
        old = work / f"vibeshine-drm-{OLD}"
        new = work / f"vibeshine-drm-{NEW}"
        self.assertEqual((old / "driver.c").read_text(), "calibrated\n")
        self.assertEqual((new / "driver.c").read_text(), "compatible\n")
        self.assertEqual(
            (work / "upstream/linux/packaging/vibeshine-vkms").read_text(), "stamped\n"
        )
        self.assertIn(OLD, (old / "dkms.conf").read_text())
        self.assertIn(NEW, (new / "dkms.conf").read_text())
        package_check = (work / "check-package").read_text()
        self.assertIn(NEW, package_check)
        self.assertIn(OLD, package_check)
        fresh_work = self.root / "fresh"
        fresh_work.mkdir()
        fresh = self.invoke(stub.replace('"$FIXTURE/work" "$FIXTURE/patches" 1', '"$FIXTURE/fresh" "$FIXTURE/patches" 0'))
        self.assertEqual(fresh.returncode, 0, fresh.stderr)
        self.assertNotIn(OLD, (fresh_work / "check-package").read_text())

        # Execute the generated checks with all service/module commands and
        # filesystem paths replaced by temporary, nonprivileged fixtures.
        for directory in (work, fresh_work):
            check = directory / "check-package"
            text = check.read_text().replace("/sys/module", str(self.root / "sys/module"))
            text = text.replace("/run/vibeshine", str(self.root / "run/vibeshine"))
            check.write_text(text)
        check_stub = '''systemctl() { printf '%s\\n' not-found; }
modinfo() { printf '%s\\n' "$MOCK_VERSION"; }
install() { :; }
export -f systemctl modinfo install
bash "$CHECK"
'''
        def check(directory, module_version):
            return self.invoke(check_stub, CHECK=str(directory / "check-package"), MOCK_VERSION=module_version)

        self.assertEqual(check(work, OLD).returncode, 0)
        self.assertEqual(check(work, NEW).returncode, 0)
        self.assertNotEqual(check(work, "foreign").returncode, 0)
        self.assertNotEqual(check(fresh_work, OLD).returncode, 0)
        self.assertEqual(check(fresh_work, NEW).returncode, 0)
        loaded = self.root / "sys/module/vibeshine_drm"
        loaded.mkdir()
        (loaded / "version").write_text(OLD)
        self.assertNotEqual(check(work, NEW).returncode, 0)
        self.assertEqual(check(work, OLD).returncode, 0)

    def test_active_service_and_capture_instance_refuse_upgrade(self):
        stub = '''systemctl() {
    if [[ $1 == list-units ]]; then printf '%s' "${INSTANCES:-}"; else printf '%s\\n' "${STATE:-inactive}"; fi
}
require_standalone_upgrade_idle
'''
        self.assertEqual(self.invoke(stub).returncode, 0)
        self.assertIn("is not idle", self.invoke(stub, STATE="active").stderr)
        self.assertIn("instances are still running", self.invoke(stub, INSTANCES="broker").stderr)

    def rollback_fixture(self):
        self.old_install()
        self.current.mkdir()
        (self.current / ".vibeshine2-source-commit").write_text(REVISION + "\n")
        work = self.root / "work"
        work.mkdir()
        for version, src in ((OLD, self.old_source), (NEW, self.current)):
            expected = work / f"vibeshine-drm-{version}"
            expected.mkdir()
            (expected / ".vibeshine2-source-commit").write_text(REVISION + "\n")
            state_dir = self.root / "dkms/vibeshine-drm" / version
            state_dir.mkdir(exist_ok=True)
            (state_dir / "source").symlink_to(src, target_is_directory=True)
        (self.root / "installed-version").write_text(OLD)

    def rollback_call(self, mode):
        stub = '''systemctl() {
    if [[ $1 == list-units ]]; then return 0; fi
    if [[ $* == *LoadState* ]]; then printf '%s\\n' not-found; else printf '%s\\n' inactive; fi
}
modinfo() {
    if [[ $3 == "$module" ]]; then cat "$FIXTURE/installed-version" 2>/dev/null; else cat "$3"; fi
}
dkms() {
    printf '%s\\n' "$*" >> "$FIXTURE/calls"
    local active="$FIXTURE/dkms/vibeshine-drm/kernel-test-kernel-$(uname -m)"
    if [[ $* == *next.frame3* ]]; then
        case "$MODE" in
            unchanged) return 1 ;;
            installed_error|foreign_active|foreign_source|unsafe_dkms|success)
                printf '%s' "$version" > "$FIXTURE/installed-version"
                printf '%s' "$version" > "$FIXTURE/modules/vibeshine_drm.ko"
                ln -sfn "$version/test-kernel/$(uname -m)" "$active"
                if [[ "$MODE" == foreign_active ]]; then ln -sfn "foreign/test-kernel/$(uname -m)" "$active"; fi
                if [[ "$MODE" == foreign_source ]]; then ln -sfn "$FIXTURE" "$FIXTURE/dkms/vibeshine-drm/$previous_version/source"; fi
                if [[ "$MODE" == unsafe_dkms ]]; then chmod 777 "$FIXTURE/dkms/vibeshine-drm/$previous_version"; fi
                [[ "$MODE" == success ]]; return ;;
            missing_error) rm "$FIXTURE/installed-version"; return 1 ;;
        esac
    fi
    local current=$(cat "$FIXTURE/installed-version" 2>/dev/null || true)
    [[ "$current" != "$previous_version" ]] || return 5
    if [[ "$current" == "$version" && $* != *--force* ]]; then return 6; fi
    printf '%s' "$previous_version" > "$FIXTURE/installed-version"
    return 0
}
install_built_module test-kernel 1 "$FIXTURE/work" "$FIXTURE/src" "$FIXTURE/dkms" "$FIXTURE/sys" "$FIXTURE/modules"
'''
        return self.invoke(stub, MODE=mode)

    def test_failed_install_leaving_old_module_needs_no_rollback(self):
        self.rollback_fixture()
        result = self.rollback_call("unchanged")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("could not restore", result.stderr)
        self.assertEqual(len((self.root / "calls").read_text().splitlines()), 1)

    def test_failed_install_with_new_active_forces_verified_rollback(self):
        self.rollback_fixture()
        result = self.rollback_call("installed_error")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("could not restore", result.stderr)
        calls = (self.root / "calls").read_text().splitlines()
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[0], f"install -m vibeshine-drm -v {NEW} -k test-kernel")
        self.assertNotIn("-", NEW)
        self.assertIn(OLD, calls[1])
        self.assertIn("--force", calls[1])
        self.assertEqual((self.root / "installed-version").read_text(), OLD)

    def test_failed_install_with_missing_module_attempts_rollback(self):
        self.rollback_fixture()
        result = self.rollback_call("missing_error")
        self.assertNotEqual(result.returncode, 0)
        calls = (self.root / "calls").read_text().splitlines()
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[0], f"install -m vibeshine-drm -v {NEW} -k test-kernel")
        self.assertNotIn("-", NEW)
        self.assertIn(OLD, calls[1])
        self.assertNotIn("--force", calls[1])
        self.assertEqual((self.root / "installed-version").read_text(), OLD)

    def test_refuses_forced_rollback_for_foreign_dkms_state(self):
        for mode in ("foreign_active", "foreign_source", "unsafe_dkms"):
            with self.subTest(mode=mode):
                # Each scenario has a separate tree and process state.
                with tempfile.TemporaryDirectory() as tmp:
                    original = self.root
                    self.root = Path(tmp)
                    try:
                        for path in ("sys/module", "src", "dkms/vibeshine-drm", "modules"):
                            (self.root / path).mkdir(parents=True)
                        self.old_source = self.root / "src" / f"vibeshine-drm-{OLD}"
                        self.current = self.root / "src" / f"vibeshine-drm-{NEW}"
                        self.rollback_fixture()
                        result = self.rollback_call(mode)
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn("could not restore", result.stderr)
                        self.assertEqual(len((self.root / "calls").read_text().splitlines()), 1)
                    finally:
                        self.root = original

    def test_successful_install_does_not_restore_old_version(self):
        self.rollback_fixture()
        result = self.rollback_call("success")
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = (self.root / "calls").read_text().splitlines()
        self.assertEqual(len(calls), 1)
        self.assertIn(NEW, calls[0])


class ManagedConnector(unittest.TestCase):
    def setUp(self):
        archive = os.environ.get("VIBESHINE_VKMS_TEST_ARCHIVE")
        if not archive:
            self.skipTest("set VIBESHINE_VKMS_TEST_ARCHIVE to the installer's pinned archive")
        self.assertEqual(
            hashlib.sha256(Path(archive).read_bytes()).hexdigest(),
            "be6c9570175bb178c9280ea298aa7781baf8784946c8e4dd7b6ad2a662916508",
        )
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.broker = self.root / "packaging/vibeshine-vkms"
        self.broker.parent.mkdir()
        with tarfile.open(archive) as pinned:
            for name in ("packaging/vibeshine-vkms", "vkms_peercred.cpp"):
                path = next(member for member in pinned if member.name.endswith(f"/linux/{name}"))
                (self.root / name).write_bytes(pinned.extractfile(path).read())
        for patch, root in (("vkms-managed-lease.patch", self.broker.parent),
                            ("vkms-capture-epoch.patch", self.root)):
            subprocess.run(
                ["patch", "--directory", root, "-p1", "--fuzz=0", "-i", INSTALLER.with_name(patch)],
                check=True, capture_output=True,
            )
        subprocess.run(
            ["c++", "-std=c++20", "-Wall", "-Wextra", "-Werror", self.root / "vkms_peercred.cpp",
             "-o", self.broker.with_name("vibeshine-vkms-peercred")],
            check=True, capture_output=True,
        )
        pool = self.root / "config/vibeshine-drm/vibeshine"
        connector = pool / "connectors/Virtual-1"
        connector.mkdir(parents=True)
        (pool / "enabled").write_text("1\n")
        (connector / "drm_name").write_text("Virtual-8\n")
        self.status = connector / "status"
        self.status.write_text("2\n")
        self.leases = self.root / "leases"

    def command(self, uid):
        return [
            "bash", "-c",
            'source "$1"; FAKE_CONFIGFS=1; configure_paths "$2/config"; '
            'configure_lease_paths "$2/leases"; configfs_is_mounted() { return 0; }; '
            'select_control_backend() { return 0; }; control_connection "$3"',
            "broker", self.broker, self.root, str(uid),
        ]

    def invoke(self, request, uid=1000):
        return subprocess.run(
            self.command(uid), input=request + "\n", timeout=4, text=True,
            capture_output=True,
        ).stdout

    def test_timing_is_published_before_ack_and_busy_claims_leave_it_alone(self):
        mode = self.status.with_name("requested_mode")
        mode.write_text("0 0 0\n")
        with subprocess.Popen(
            self.command(1000), stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        ) as held:
            held.stdin.write("claim Virtual-8 2560 1440 138000\n")
            held.stdin.flush()
            self.assertEqual(held.stdout.readline(), "OK claimed Virtual-8\n")
            self.assertEqual(self.status.read_text(), "1\n")
            self.assertEqual(self.invoke("claim Virtual-8 1920 1080 60000"), "BUSY Virtual-8\n")
            self.assertEqual(mode.read_text(), "2560 1440 138000\n")
            held.stdin.close()
            self.assertEqual(held.stdout.readline(), "OK retired Virtual-8\n")
        self.assertEqual(self.status.read_text(), "2\n")

    def test_connection_retires_only_its_claim_and_allows_relaunch(self):
        for _ in range(2):
            before_claim = time.monotonic_ns()
            with subprocess.Popen(
                self.command(1000), stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
            ) as held:
                held.stdin.write("claim Virtual-8\n")
                held.stdin.flush()
                self.assertEqual(held.stdout.readline(), "OK claimed Virtual-8\n")
                self.assertEqual(self.status.read_text(), "1\n")
                epoch = int(os.getxattr(self.leases / "Virtual-1.owner", "user.streaming_capture_epoch"), 16)
                self.assertLess(before_claim, epoch)
                self.assertLessEqual(epoch, time.monotonic_ns())
                self.assertEqual(
                    self.invoke("claim Virtual-8"), "BUSY Virtual-8\n"
                )
                self.assertIn("managed lease", self.invoke("disconnect Virtual-8"))
                self.assertIn("managed lease", self.invoke("disconnect Virtual-8", uid=0))
                self.assertEqual(self.status.read_text(), "1\n")
                held.stdin.close()
                self.assertEqual(held.stdout.readline(), "OK retired Virtual-8\n")
                self.assertEqual(held.wait(timeout=4), 0)
                self.assertEqual(self.status.read_text(), "2\n")
                self.assertFalse((self.leases / "Virtual-1.managed").exists())
                self.assertFalse((self.leases / "Virtual-1.owner").exists())

    def test_eof_during_acquisition_and_existing_owner(self):
        claim = "claim Virtual-8"
        self.assertEqual(self.invoke(claim), "OK claimed Virtual-8\nOK retired Virtual-8\n")
        self.assertEqual(self.status.read_text(), "2\n")
        self.assertEqual(self.invoke("connect Virtual-8"), "OK connected Virtual-8\n")
        self.assertNotIn("user.streaming_capture_epoch", os.listxattr(self.leases / "Virtual-1.owner"))
        self.assertEqual(self.invoke(claim), "EXTERNAL Virtual-8\n")
        self.assertEqual(self.status.read_text(), "1\n")
        self.assertEqual(self.invoke("disconnect Virtual-8"), "OK disconnected Virtual-8\n")

    def test_retirement_when_the_claim_acknowledgement_cannot_be_delivered(self):
        with subprocess.Popen(
            self.command(1000), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, text=True,
        ) as abandoned:
            abandoned.stdout.close()
            abandoned.stdin.write("claim Virtual-8\n")
            abandoned.stdin.close()
            abandoned.wait(timeout=4)
        self.assertEqual(self.status.read_text(), "2\n")
        self.assertFalse((self.leases / "Virtual-1.managed").exists())
        self.assertFalse((self.leases / "Virtual-1.owner").exists())


if __name__ == "__main__":
    unittest.main()
