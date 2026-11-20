#!/usr/bin/env bash
# Link every world crate (Cargo.toml `[package.metadata.gas] world = "..."`) on its own as a component and
# verify that it imports / exports nothing outside that world (tools/wit-world-check), then reject host
# capabilities reached through `std` (clippy.toml). Usage: tools/check_wit_worlds.sh [<app-world> <app.wasm>]
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET_DIR=target/world-check
TRIPLE=wasm32-wasip2
PROFILE=world-check

# "<package> <world>" for every workspace member that declares a world.
mapfile -t crates < <(cargo metadata --no-deps --format-version 1 --locked |
	node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{for(const p of JSON.parse(s).packages){const w=p.metadata&&p.metadata.gas&&p.metadata.gas.world;if(w)console.log(p.name+" "+w)}})')

pairs=()
for entry in "${crates[@]}"; do
	read -r pkg world <<<"$entry"
	cargo rustc --quiet --locked -p "$pkg" --lib --target "$TRIPLE" --profile "$PROFILE" \
		--target-dir "$TARGET_DIR" --crate-type cdylib
	pairs+=("$world" "$TARGET_DIR/$TRIPLE/$PROFILE/${pkg//-/_}.wasm")
done
# The deployed component (built by the Makefile) against the composed world.
if [[ $# -ge 2 ]]; then
	pairs+=("$1" "$2")
fi

cargo run --quiet --locked --release -p wit-world-check --target-dir "$TARGET_DIR" -- wit "${pairs[@]}"

# Host capabilities must come from the crate's world, not from std (see clippy.toml).
cargo clippy --quiet --locked --workspace --exclude wit-world-check --lib --target "$TRIPLE" \
	--profile "$PROFILE" --target-dir "$TARGET_DIR" -- \
	-A clippy::all -D clippy::disallowed_methods -D clippy::disallowed_types -D clippy::disallowed_macros
echo "WIT world boundaries: OK"
