#!/usr/bin/env python3
"""Resolve target-specific features without selecting the wrong root device."""
import argparse


def select_features(base, root="auto", stage3=""):
    features = list(dict.fromkeys(base.replace(",", " ").split()))
    roots = {"qfs-root-usb", "qfs-root-nvme"}
    found = roots.intersection(features)
    if len(found) > 1:
        raise ValueError("USB and NVMe QFS roots are mutually exclusive")
    if root != "auto":
        if "full-boot" not in features:
            raise ValueError("a native QFS root image requires full-boot")
        expected = "qfs-root-" + root
        if found - {expected}:
            raise ValueError(f"{root} image cannot select {next(iter(found))}")
        if expected not in features:
            features.append(expected)
    if stage3 == "1" and "hw-amdgpu-stage3" not in features:
        features.append("hw-amdgpu-stage3")
    if stage3 == "0" and "hw-amdgpu-stage3" in features:
        features.remove("hw-amdgpu-stage3")
    return features


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--features", required=True)
    parser.add_argument("--root", choices=("auto", "usb", "nvme"), default="auto")
    parser.add_argument("--amdgpu-stage3", choices=("", "0", "1"), default="")
    args = parser.parse_args()
    try:
        print(" ".join(select_features(args.features, args.root, args.amdgpu_stage3)))
    except ValueError as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
