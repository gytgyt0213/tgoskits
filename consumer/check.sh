#!/bin/bash
set -euo pipefail
root=$(git rev-parse --show-toplevel)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cp "$(dirname "$0")/adapter.rs" "$dir/"
cp "$(dirname "$0")/svm_only.rs" "$dir/"
cat > "$dir/Cargo.toml" <<MANIFEST
[package]
name = "c-consumer"
edition = "2024"
version = "0.0.0"
publish = false
[workspace]
[lib]
path = "adapter.rs"
[dependencies]
ax-cpu = { path = "$root/components/axcpu", features = ["virtualization"] }
axaddrspace = { path = "$root/virtualization/axaddrspace" }
axvm-execution = { path = "$root/virtualization/axvm/execution" }
MANIFEST
cp "$root/Cargo.lock" "$dir/Cargo.lock"
export CARGO_TARGET_DIR="$dir/target" CARGO_BUILD_JOBS=2
cd "$dir"
cargo check --offline --target x86_64-unknown-none
cargo test --offline --lib
cat > negative.rs <<'NEGATIVE'
#![no_std]
fn send<T: Send>() {}
pub fn assert_send() {
    send::<axvm_execution::RunSession<'static, u32>>();
}
NEGATIVE
sed -i 's/path = "adapter.rs"/path = "negative.rs"/' Cargo.toml
if cargo check --offline --target x86_64-unknown-none > nontransferable.log 2>&1; then exit 1; fi
grep 'cannot be sent between threads safely' nontransferable.log
echo 'OK: rejected RunSession: Send'
cat > negative.rs <<'NEGATIVE'
#![no_std]
pub fn accept<M: axaddrspace::MappingOwner>() {}
pub fn assert_raw_address() { accept::<usize>(); }
NEGATIVE
if cargo check --offline --target x86_64-unknown-none > raw.log 2>&1; then exit 1; fi
grep -E 'trait bound .*usize.*MappingOwner.*not satisfied' raw.log
echo 'OK: rejected raw usize owner'
sed -i 's/path = "negative.rs"/path = "svm_only.rs"/' Cargo.toml
sed -i '/^axaddrspace =/d' Cargo.toml
RUSTFLAGS='-Dwarnings' cargo check --offline --target x86_64-unknown-none
echo 'OK: SVM-only bind, run and unbind with upstream ax-cpu, compile only'
