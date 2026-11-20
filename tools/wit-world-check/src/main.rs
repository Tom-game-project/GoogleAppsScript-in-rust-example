//! Verifies that a built component stays inside the WIT world it declares.
//!
//! ```text
//! wit-world-check <wit-dir> <world> <component.wasm> [<world> <component.wasm> ...]
//! ```
//!
//! For every pair, the component's actual imports and exports (decoded from the binary, i.e. what the code
//! really links against after dead-code elimination) must be a subset of the world's declared imports and
//! exports. This catches every way of reaching an undeclared host service — another crate's bindings, a
//! hand-written `extern` block, a transitive dependency — because they all end up as component imports.
//!
//! The only imports allowed outside the world are the WASI 0.2 interfaces that Rust's `std` runtime for
//! `wasm32-wasip2` always links (stdio, exit, environment, monotonic clock, `wasi:io`). Using them through
//! `std` APIs (`std::env`, `Instant`, `println!`, …) is rejected separately by clippy (`clippy.toml`), since
//! the import list cannot tell such uses apart from the runtime's own.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use wit_parser::decoding::{DecodedWasm, decode};
use wit_parser::{Resolve, WorldId};

/// WASI 0.2 interfaces imported by Rust's `std` runtime itself on `wasm32-wasip2` (without any WIT world).
const STD_RUNTIME_IMPORTS: &[&str] = &[
    "wasi:io/error",
    "wasi:io/poll",
    "wasi:io/streams",
    "wasi:cli/stdin",
    "wasi:cli/stdout",
    "wasi:cli/stderr",
    "wasi:cli/exit",
    "wasi:cli/environment",
    "wasi:cli/terminal-input",
    "wasi:cli/terminal-output",
    "wasi:cli/terminal-stdin",
    "wasi:cli/terminal-stdout",
    "wasi:cli/terminal-stderr",
    "wasi:clocks/monotonic-clock",
];

fn is_std_runtime_import(name: &str) -> bool {
    match name.split_once("@0.2.") {
        Some((iface, _)) => STD_RUNTIME_IMPORTS.contains(&iface),
        None => false,
    }
}

struct Surface {
    imports: BTreeSet<String>,
    exports: BTreeSet<String>,
}

fn surface(resolve: &Resolve, world: WorldId) -> Surface {
    let w = &resolve.worlds[world];
    Surface {
        imports: w.imports.keys().map(|k| resolve.name_world_key(k)).collect(),
        exports: w.exports.keys().map(|k| resolve.name_world_key(k)).collect(),
    }
}

fn declared(wit_dir: &Path, world: &str) -> Result<Surface> {
    let mut resolve = Resolve::new();
    resolve.all_features = true;
    let (pkg, _) = resolve
        .push_dir(wit_dir)
        .with_context(|| format!("failed to parse WIT in {}", wit_dir.display()))?;
    let world = resolve.select_world(&[pkg], Some(world))?;
    Ok(surface(&resolve, world))
}

fn actual(component: &Path) -> Result<Surface> {
    let bytes =
        std::fs::read(component).with_context(|| format!("failed to read {}", component.display()))?;
    match decode(&bytes).with_context(|| format!("failed to decode {}", component.display()))? {
        DecodedWasm::Component(resolve, world) => Ok(surface(&resolve, world)),
        DecodedWasm::WitPackage(..) => bail!("{} is a WIT package, not a component", component.display()),
    }
}

/// Returns the violations of one component against its world.
fn check(wit_dir: &Path, world: &str, component: &Path) -> Result<Vec<String>> {
    let want = declared(wit_dir, world)?;
    let got = actual(component)?;
    let mut errors = Vec::new();
    for import in &got.imports {
        if !want.imports.contains(import) && !is_std_runtime_import(import) {
            errors.push(format!("imports `{import}`, which world `{world}` does not declare"));
        }
    }
    for export in &got.exports {
        if !want.exports.contains(export) {
            errors.push(format!("exports `{export}`, which world `{world}` does not declare"));
        }
    }
    Ok(errors)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 || args.len() % 2 == 0 {
        eprintln!("usage: wit-world-check <wit-dir> <world> <component.wasm> [<world> <component.wasm> ...]");
        return ExitCode::from(2);
    }
    let wit_dir = Path::new(&args[0]);
    let mut failed = false;
    for pair in args[1..].chunks(2) {
        let (world, component) = (&pair[0], Path::new(&pair[1]));
        match check(wit_dir, world, component) {
            Ok(errors) if errors.is_empty() => {
                println!("ok    {world:<30} {}", component.display());
            }
            Ok(errors) => {
                failed = true;
                println!("FAIL  {world:<30} {}", component.display());
                for e in errors {
                    println!("        {e}");
                }
            }
            Err(e) => {
                failed = true;
                println!("ERROR {world:<30} {}: {e:#}", component.display());
            }
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
