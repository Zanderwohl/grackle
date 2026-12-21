#!/usr/bin/env python3
"""Build the browser package from the locked Rust dependencies."""
import json
import os
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
TARGET = "wasm32-unknown-unknown"
os.chdir(ROOT)
metadata = json.loads(subprocess.check_output([
    "cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET,
]))
target_dir = Path(metadata["target_directory"])
package = next(p["id"] for p in metadata["packages"] if p["manifest_path"] == str(ROOT / "Cargo.toml"))
bindgen = next(p["version"] for p in metadata["packages"] if p["name"] == "wasm-bindgen")
installed = subprocess.check_output(["wasm-bindgen", "--version"], text=True).strip()
if installed != f"wasm-bindgen {bindgen}":
    raise SystemExit(f"Cargo.lock requires wasm-bindgen-cli {bindgen}. Found {installed}.")
build = subprocess.run([
    "cargo", "build", "--message-format=json-render-diagnostics", "--locked",
    "--profile", "web", "--bin", "grackle", "--target", TARGET,
], check=True, stdout=subprocess.PIPE, text=True)
messages = (json.loads(line) for line in build.stdout.splitlines())
media = next(Path(m["out_dir"]) / "browser-media" for m in messages
             if m["reason"] == "build-script-executed" and m["package_id"] == package)
subprocess.run(["wasm-bindgen", "--target", "web", "--remove-name-section", "--no-typescript",
                "--out-dir", "web/pkg", target_dir / TARGET / "web" / "grackle.wasm"], check=True)

packaged_media = ROOT / "web/pkg/media"
if packaged_media.exists():
    shutil.rmtree(packaged_media)
shutil.copytree(media, packaged_media)
