//! GAS API sample `wasi-examples`: WASI clocks / timezone / random / environment on GAS. (world `wasi-examples-command`).
#![deny(unsafe_code)]

/// WIT bindings of the `wasi-examples-command` world: the only host services this sample can reach.
#[allow(unsafe_code)]
mod wit {
    wit_bindgen::generate!({
        world: "wasi-examples-command",
        path: "../../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::wasi_examples::*;
use crate::wit::gas::logger::logger;

struct Component;

/// `wasi-examples`: WASI clocks / timezone / random / environment on GAS.
impl Guest for Component {
    fn wasi_showcase_example() {
        use crate::wit::wasi::{cli::environment, clocks, random};

        // This sample exists to show std's stdout / stderr working on GAS (wired to Logger / console.error by
        // js/wasi-io.ts), so it is the one place allowed to use them; everything else must use gas:logger.
        #[expect(clippy::disallowed_macros, reason = "demonstrates std stdio on GAS")]
        {
            println!("[Rust WASI stdout] Hello from Rust println! in GAS");
            eprintln!("[Rust WASI stderr] Hello from Rust eprintln! in GAS");
        }

        let sys_now = clocks::system_clock::now();
        let tz_id = clocks::timezone::iana_id();
        let tz_offset = clocks::timezone::utc_offset(sys_now);
        logger::log(&format!(
            "WASI system-clock: {}s {}ns, timezone={:?}, utc_offset_ns={:?}",
            sys_now.seconds, sys_now.nanoseconds, tz_id, tz_offset
        ));

        let rand_u64 = random::random::get_random_u64();
        let seed = random::insecure_seed::get_insecure_seed();
        logger::log(&format!("WASI random u64={}, seed={:?}", rand_u64, seed));

        let envs = environment::get_environment();
        let cwd = environment::get_initial_cwd();
        logger::log(&format!("WASI environment count: {}, cwd: {:?}", envs.len(), cwd));
        // Environment variables are GAS Script Properties, which may hold secrets: log names only.
        for (k, v) in envs.iter().take(5) {
            logger::log(&format!("  ENV: {} = <{} chars>", k, v.chars().count()));
        }
    }
}

#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
