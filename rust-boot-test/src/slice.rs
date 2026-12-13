//! The slicing engine (HLD-03 §6 tier b): reachability over the descriptor
//! graph, applied through core's exclusion primitive.

use std::any::TypeId;
use std::collections::HashSet;

use rust_boot_core::{component_descriptors, ContextBuilder};

#[cfg(feature = "web")]
use crate::harness::HarnessError;

/// Prune every `#[component]` not transitively required by `seeds`.
///
/// Config structs are untouched (they are `#[config]` descriptors, always bound
/// from the merged config — pruning them would change what the app *reads*, not
/// what it builds) and so are this harness's own registrations: a leaf a test
/// registered is by definition wanted, and if nothing uses it, that is the
/// test's business, not the graph's.
pub(crate) fn prune_to(mut builder: ContextBuilder, seeds: &[TypeId]) -> ContextBuilder {
    let descs = component_descriptors();

    // Transitive closure of the seed set over constructor edges (deps are
    // TypeId-keyed, so this is the same identity the validator uses — no name
    // matching anywhere, ADR-0008 amendment).
    let mut live: HashSet<TypeId> = HashSet::new();
    let mut stack: Vec<TypeId> = seeds.to_vec();
    while let Some(id) = stack.pop() {
        if !live.insert(id) {
            continue;
        }
        if let Some(d) = descs.iter().find(|d| (d.type_id)() == id) {
            for dep in d.deps {
                stack.push((dep.type_id)());
            }
        }
    }

    for d in descs {
        let id = (d.type_id)();
        if !live.contains(&id) {
            builder = builder.exclude_id(id, d.type_name);
        }
    }
    builder
}

/// TypeIds the controllers in this binary inject — the `@WebMvcTest` seed set.
///
/// Note what seeds a *controller* cannot: the controller's own type is not a
/// component (its `build_router` reads the context directly), so pruning keeps
/// the injected services and everything below them, and drops the rest.
#[cfg(feature = "web")]
pub fn web_slice_seeds() -> Result<Vec<TypeId>, HarnessError> {
    sorted_seed_ids(None)
}

/// Seeds for a named subset of controllers (the per-`@WebMvcTest` flavour).
///
/// Matching is on `ControllerDescriptor::name` — the descriptor's diagnostics
/// identity (a type path like `web_demo::controllers::OrderController`), not a
/// resolution key, so this does not reopen the string-name DI question
/// (ADR-0008 amendment): names *select which controllers to serve*, TypeIds
/// still decide what the graph can build.
#[cfg(feature = "web")]
pub fn controller_seeds(names: &[&str]) -> Result<Vec<TypeId>, HarnessError> {
    sorted_seed_ids(Some(names))
}

#[cfg(feature = "web")]
fn sorted_seed_ids(names: Option<&[&str]>) -> Result<Vec<TypeId>, HarnessError> {
    let all = rust_boot_web::sorted_controllers();
    let chosen: Vec<&rust_boot_web::ControllerDescriptor> = match names {
        None => all.to_vec(),
        Some(want) => {
            // Validate names first: an unknown controller would silently widen
            // or empty the slice, which is the D2 failure mode.
            for w in want {
                if !all.iter().any(|c| c.name == *w) {
                    return Err(HarnessError::UnknownController {
                        name: (*w).to_string(),
                        known: all.iter().map(|c| c.name).collect::<Vec<_>>().join(", "),
                    });
                }
            }
            all.into_iter().filter(|c| want.contains(&c.name)).collect()
        }
    };
    let mut ids: Vec<TypeId> = chosen
        .iter()
        .flat_map(|c| c.injected.iter().map(|i| (i.type_id)()))
        .collect();
    ids.sort_by_key(|id| format!("{id:?}")); // deterministic pruning order
    Ok(ids)
}
