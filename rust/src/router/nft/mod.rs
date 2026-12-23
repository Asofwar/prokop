//! The nft control plane builds an entire batch before handing it to nft.
mod batch;
pub(super) mod bridge;
mod guard;
pub(super) use guard::dpi_state;
mod input;
mod killswitch;
pub(super) use killswitch::protection;
mod policy;
pub(super) use input::{combined_domain, domain_value, ports, prefixed, tokens};
pub(super) use policy::{condition, signature_body, valid_iface};
mod route;
mod sets;
use batch::Nft;
#[cfg(feature = "test-fixtures")]
pub(super) use policy::Rule;
use policy::*;
use std::collections::HashSet;

fn network<'a>(router: &Router, mode: &str, args: &'a [&'a str]) -> Result<(Value, &'a [&'a str])> {
    let fixture = mode.ends_with("-fixture");
    let request = if fixture { arg(args, 0) } else { "" };
    let rest = if fixture {
        args.get(1..).unwrap_or_default()
    } else {
        args
    };
    let section = if mode.ends_with("for-section-fixture") || mode.ends_with("for-uci-section") {
        arg(rest, 0)
    } else {
        ""
    };
    let snapshot = router.data(
        "network",
        json!({"fixture":request,"section":section,"dhcp":mode.contains("runtime-from-uci")||mode.starts_with("killswitch-render")}),
    )?;
    Ok((snapshot, rest))
}
mod base;
mod import;
pub(super) use import::Importer;
mod intercept;
mod priority;
use super::*;
use priority::Priority;

// Test adapters must see the same nft invocation even when the host has
// its own table. Production only skips the CLI on a positive kernel reply.
pub(super) fn table_present(name: &str) -> bool {
    #[cfg(all(target_os = "linux", not(feature = "test-fixtures")))]
    if prokop_process::inet_table_confirmed(name) {
        return true;
    }
    quiet("nft", &["-t", "list", "table", "inet", name])
}

pub(super) fn dispatch(router: &Router, argv: &[&str]) -> Result<u8> {
    let Some((&mode, args)) = argv.split_first() else {
        return Ok(1);
    };
    let ok = match mode {
        "native-dns-listeners-fixture" => {
            let (data, _) = network(router, mode, args)?;
            println!("{}", json_text(&native::listeners(data.items("sections"))));
            true
        }
        "killswitch-render" | "killswitch-render-fixture" => {
            let (data, args) = network(router, mode, args)?;
            let result = protection(&data, args);
            println!("{}", json_text(&result));
            result.on("ok")
        }
        "nft-create-runtime-output-rules" => {
            Nft::new(arg(args, 0)).fake(
                None,
                [arg(args, 6), field_or(args, 10, priority::V6)],
                arg(args, 5),
            )?;
            true
        }
        "nft-create-runtime-base"
        | "nft-create-runtime-base-from-uci"
        | "nft-create-full-runtime-from-uci"
        | "nft-rebuild-runtime-from-uci"
        | "nft-create-provider-output-rules-from-uci"
        | "nft-create-provider-output-rules-fixture" => {
            let (data, args) = network(router, mode, args)?;
            base::build(&data, mode, args)?;
            true
        }
        "nft-add-section-priority-rules-fixture" => {
            let (data, args) = network(router, mode, args)?;
            priority::fixture(&data, args)?;
            true
        }
        s if s.ends_with("for-uci-section") || s.ends_with("for-section-fixture") => {
            let (snapshot, args) = network(router, mode, args)?;
            import::update(&snapshot, mode, args)?;
            true
        }
        "nft-prepare-chunks" | "nft-add-file-chunks-to-set" => {
            sets::single(mode, args)?;
            true
        }
        "nft-runtime-signature" | "nft-runtime-signature-fixture" => {
            println!(
                "{}",
                hash_data(&signature_body(&network(router, mode, args)?.0, false))?
            );
            true
        }
        "nft-populate-runtime-sets-fixture" | "nft-populate-runtime-sets-from-uci" => {
            let (data, args) = network(router, mode, args)?;
            if yes(arg(args, 0)) {
                Nft::new(arg(args, 2)).populate(data.items("sections"), arg(args, 1))?;
            }
            true
        }
        "nft-table-present-fixture" => guard::table_present(arg(args, 0)),
        "nft-validate-candidate-batch" | "nft-commit-candidate-batch" => {
            guard::candidate(arg(args, 0), mode == "nft-validate-candidate-batch")
        }
        "install-transition-guard" | "remove-transition-guard" => guard::transition(
            arg(args, 0),
            arg(args, 1),
            mode == "remove-transition-guard",
        ),
        s if s.contains("dpi-transition-guard") => guard::action(mode, arg(args, 0)),
        "ensure-bridge-netfilter-disabled" => bridge::action(false),
        "restore-bridge-netfilter" => bridge::action(true),
        s if s.contains("tproxy-") => route::action(mode, args),
        "nft-apply-candidate-batch" => {
            guard::candidate(arg(args, 0), true) && guard::candidate(arg(args, 0), false)
        }
        _ => return input::action(mode, args),
    };
    Ok(u8::from(!ok))
}
