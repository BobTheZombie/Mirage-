"""Accelerated profile coverage and real Make configuration resolution."""
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
PROFILE = ROOT / "configs/accelerated.mirage.conf"
spec = importlib.util.spec_from_file_location(
    "select_kernel_features", ROOT / "tools/select-kernel-features.py")
selector = importlib.util.module_from_spec(spec)
spec.loader.exec_module(selector)

ROOTS = {"qfs-root-usb", "qfs-root-nvme"}
EXCLUDED = {
    "default", "mock", "qfs-std", "emergency-boot", "seed-rs-qemu-emergency",
    "qfs-smp-trace", "qfs-verbose-trace", "boot-trace", "bootdiag-verbose",
    "bootdiag-raw-hw",
} | ROOTS


def selected_profile_features():
    options = tomllib.loads(
        (ROOT / "config/MirageConfig.toml").read_text())["options"]
    values = dict(line.split("=", 1) for line in PROFILE.read_text().splitlines()
                  if line.startswith("CONFIG_"))
    features = {opt["cargo_feature"] for opt in options
                if "cargo_feature" in opt and values[opt["symbol"]] == "y"}
    return features


class KernelConfigTests(unittest.TestCase):
    def test_profile_covers_every_normal_kernel_feature(self):
        cargo = tomllib.loads((ROOT / "Cargo.toml").read_text())["features"]
        self.assertEqual(selected_profile_features(), set(cargo) - EXCLUDED)

    def test_target_root_selection_and_deduplication(self):
        base = "full-boot,hw-amdgpu-stage3 hw-framebuffer hw-framebuffer"
        for root in ("usb", "nvme"):
            effective = selector.select_features(base, root)
            self.assertEqual(set(effective) & ROOTS, {"qfs-root-" + root})
            self.assertEqual(effective.count("hw-framebuffer"), 1)
            self.assertIn("hw-amdgpu-stage3", effective)
        self.assertFalse(set(selector.select_features(base)) & ROOTS)

    def test_root_conflicts_and_incomplete_boot_rejected(self):
        with self.assertRaises(ValueError):
            selector.select_features("full-boot qfs-root-nvme", "usb")
        with self.assertRaises(ValueError):
            selector.select_features("full-boot qfs-root-usb", "nvme")
        with self.assertRaises(ValueError):
            selector.select_features("full-boot qfs-root-usb,qfs-root-nvme")
        with self.assertRaises(ValueError):
            selector.select_features("hw-framebuffer", "usb")

    def test_explicit_stage3_switch(self):
        self.assertNotIn("hw-amdgpu-stage3", selector.select_features(
            "full-boot hw-amdgpu-stage3", "usb", "0"))
        self.assertIn("hw-amdgpu-stage3", selector.select_features(
            "full-boot hw-amdgpu", "usb", "1"))


@unittest.skipUnless(shutil.which("cargo") and shutil.which("make"),
                     "requires the Mirage host Rust/Make toolchain")
class MakeConfigTests(unittest.TestCase):
    def make(self, *args):
        env = os.environ.copy()
        # Ignore the developer shell's explicit build overrides.
        for key in ("MAKEFLAGS", "MFLAGS", "MAKEOVERRIDES", "CONFIG_FILE",
                    "MIRAGE_FEATURES", "USB_FEATURES", "QFS_QEMU_FEATURES",
                    "AMDGPU_STAGE3", "QFS_QEMU_LEGACY", "KERNEL_FEATURES",
                    "QEMU_FEATURES", "SMP_AVX", "SMP_CLOCK", "SMP_KTHREADS",
                    "SMP_SYSRET", "SMP_PMU", "SMP_LOCAL_WINDOW", "SMP_X2APIC",
                    "SMP_NUMA", "NVME_MULTIQUEUE", "NVME_MSIX", "NVME_PARALLEL_IO",
                    "NVME_DEEP_QUEUES", "QFS_SMP_TRACE", "QFS_VERBOSE_TRACE",
                    "QFS_WRITEBACK", "QFS_MTSS_WORKERS", "QFS_PERFORMANCE",
                    "QFS_LARGE_STAGING", "QFS_ASYNC_WRITEBACK"):
            env.pop(key, None)
        result = subprocess.run(["make", "-s", *args], cwd=ROOT, env=env,
                                text=True, capture_output=True, timeout=120)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def test_normal_image_targets_consume_default_profile(self):
        original = PROFILE.read_bytes()
        for target, root in (("config-print-usb", "usb"),
                             ("config-print-nvme", "nvme")):
            effective = set(self.make(target).split())
            self.assertEqual(effective, selected_profile_features() |
                             {"qfs-root-" + root})
        self.assertEqual(PROFILE.read_bytes(), original)

    def test_explicit_overrides_and_conservative_profile(self):
        legacy = set(self.make("config-print-nvme", "SMP_AVX=1").split())
        self.assertIn("hw-smp-avx", legacy)
        self.assertNotIn("qfs-async-writeback", legacy)
        self.assertNotIn("hw-amdgpu-stage3", set(self.make(
            "config-print-usb", "AMDGPU_STAGE3=0").split()))
        safe = set(self.make("config-print-usb",
                             "CONFIG_FILE=configs/usb-bringup.mirage.conf").split())
        self.assertIn("qfs-root-usb", safe)
        self.assertIn("hw-amdgpu-stage3", safe)
        self.assertNotIn("qfs-async-writeback", safe)
        self.assertNotIn("hw-mtss-kthreads", safe)
        self.assertEqual(set(self.make("config-print-usb",
                                       "MIRAGE_FEATURES=full-boot,hw-framebuffer").split()),
                         {"full-boot", "hw-framebuffer", "qfs-root-usb"})

    def test_parallel_generation(self):
        result = self.make("-j4", "config-check", "config-print-usb", "config-print-nvme")
        self.assertIn("qfs-root-usb", result)
        self.assertIn("qfs-root-nvme", result)


if __name__ == "__main__":
    unittest.main()
