#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use quote::{format_ident, quote, ToTokens};
use syn::parse::Parser;
use syn::{
    parse_macro_input, Attribute, Error, Fields, FnArg, GenericArgument, ImplItem, ItemFn,
    ItemImpl, ItemStruct, LitStr, PathArguments, ReturnType, Type,
};

/// Registers an inherent `impl` block's type as a rust-boot singleton component.
///
/// ```ignore
/// #[component]
/// impl OrderService {
///     pub fn new(repo: Arc<OrderRepo>, cfg: Arc<DbConfig>) -> Self { /* ... */ }
/// }
/// ```
///
/// With the `lifecycle` flag, the component's `rust_boot_core::Lifecycle`
/// hooks are run by `AppContext::start`/`stop` (deps first / reverse):
///
/// ```ignore
/// #[component(lifecycle)]
/// impl DbPool { pub fn new() -> Self { /* ... */ } }
/// ```
///
/// The macro:
/// - passes the `impl` through unchanged;
/// - emits a `ComponentDescriptor` registered into `rust_boot_core::COMPONENTS`
///   via a `linkme` distributed slice (ADR-0003/0007);
/// - resolves dependencies by `TypeId` (ADR-0008): every `fn new` parameter
///   must be `Arc<T>`, and `T`'s `TypeId` is the dependency edge;
/// - emits a `make` fn that looks deps up in the store and calls `new`
///   (constructor injection, ADR-0003);
/// - for `lifecycle`, emits an upcast fn — if the type does not implement
///   `Lifecycle`, the generated cast is a compile error.
///
/// Missing/duplicate/cycle validation happens at startup (ADR-0014), not here —
/// the macro cannot see components from other crates at expansion time.
///
/// # Dependency contract
///
/// Crates using `#[component]` only need a dependency on `rust-boot-core` (or the
/// `rust-boot-framework` umbrella). The internal `linkme` distributed slice references are
/// redirected via `#[linkme(crate = ::rust_boot_core::__private::linkme)]`, so
/// downstream crates do not need a direct `linkme` dependency in `Cargo.toml`.
#[proc_macro_attribute]
pub fn component(attr: TokenStream, item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as ItemImpl);
    let lifecycle = match parse_component_attr(attr) {
        Ok(flag) => flag,
        Err(e) => return e.to_compile_error().into(),
    };
    match expand_component(input, lifecycle) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn parse_component_attr(attr: TokenStream) -> Result<bool, Error> {
    if attr.is_empty() {
        return Ok(false);
    }
    let ident = syn::parse::<syn::Ident>(attr)?;
    if ident == "lifecycle" {
        Ok(true)
    } else {
        Err(Error::new_spanned(
            ident,
            "unknown #[component(…)] option — expected `lifecycle`",
        ))
    }
}

fn expand_component(input: ItemImpl, lifecycle: bool) -> Result<proc_macro2::TokenStream, Error> {
    if input.trait_.is_some() {
        return Err(Error::new_spanned(
            input.impl_token,
            "#[component] must be applied to an inherent impl block (no trait)",
        ));
    }
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "#[component] does not support generic types (v0.1)",
        ));
    }

    // Clone the owned data we need before `input` is moved into the output.
    let self_ty: Type = (*input.self_ty).clone();
    let name_ident = type_last_segment(&self_ty)?;
    let type_name_expr = quote! {
        ::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name_ident))
    };

    // Locate `fn new`.
    let mut ctor: Option<&syn::ImplItemFn> = None;
    for item in &input.items {
        if let ImplItem::Fn(f) = item {
            if f.sig.ident == "new" {
                if ctor.is_some() {
                    return Err(Error::new_spanned(
                        f,
                        "#[component] found multiple `new` methods on this impl",
                    ));
                }
                ctor = Some(f);
            }
        }
    }
    let ctor = ctor.ok_or_else(|| {
        Error::new_spanned(
            &input,
            "#[component] requires a `pub fn new(...)` constructor on this impl",
        )
    })?;
    if ctor
        .sig
        .inputs
        .iter()
        .any(|a| matches!(a, FnArg::Receiver(_)))
    {
        return Err(Error::new_spanned(
            ctor,
            "`new` must be an associated function (no `self` parameter)",
        ));
    }

    // Derive deps from constructor parameters (v0.1: all must be `Arc<T>`).
    // A concrete `T` resolves via `Store::get`; a `dyn Trait + Send + Sync` via
    // `Store::get_dyn` (the ADR-0019 trait-object DI seam).
    let mut dep_types: Vec<Type> = Vec::new();
    let mut dep_vars: Vec<syn::Ident> = Vec::new();
    let mut dep_lets: Vec<proc_macro2::TokenStream> = Vec::new();
    for (i, arg) in ctor.sig.inputs.iter().enumerate() {
        let FnArg::Typed(pat_type) = arg else {
            continue;
        };
        let inner = arc_inner_type(&pat_type.ty)?;
        let var = format_ident!("__rust_boot_dep{}", i);
        let lookup = if matches!(inner, Type::TraitObject(_)) {
            quote! { ::rust_boot_core::Store::get_dyn::<#inner>(__rust_boot_store) }
        } else {
            quote! { ::rust_boot_core::Store::get::<#inner>(__rust_boot_store) }
        };
        dep_lets.push(quote! {
            let #var: ::std::sync::Arc<#inner> = #lookup.ok_or_else(|| {
                ::rust_boot_core::ContextError::construct(
                    #type_name_expr,
                    ::std::any::type_name::<#inner>(),
                )
            })?;
        });
        dep_types.push(inner);
        dep_vars.push(var);
    }

    let static_ident = format_ident!("_RUST_BOOT_COMPONENT_{}", name_ident);
    let make_ident = format_ident!("_rust_boot_make_{}", name_ident);

    // Lifecycle upcast: emitted only with #[component(lifecycle)]. The cast
    // `Arc<T> -> Arc<dyn Lifecycle>` fails to compile if T doesn't implement
    // Lifecycle — the compile-time check for the flag.
    let lifecycle_tokens = if lifecycle {
        let lc_ident = format_ident!("_rust_boot_as_lifecycle_{}", name_ident);
        (
            quote! {
                #[allow(non_snake_case)]
                fn #lc_ident(
                    __rust_boot_arc: &::std::sync::Arc<
                        dyn ::std::any::Any + ::std::marker::Send + ::std::marker::Sync,
                    >,
                ) -> ::std::option::Option<
                    ::std::sync::Arc<dyn ::rust_boot_core::Lifecycle>,
                > {
                    __rust_boot_arc
                        .clone()
                        .downcast::<#self_ty>()
                        .ok()
                        .map(|__t| __t as ::std::sync::Arc<dyn ::rust_boot_core::Lifecycle>)
                }
            },
            quote! { ::std::option::Option::Some(#lc_ident) },
        )
    } else {
        (quote! {}, quote! { ::std::option::Option::None })
    };
    let (lc_fn, lc_field) = lifecycle_tokens;

    Ok(quote! {
        #input

        #[allow(non_snake_case)]
        fn #make_ident(
            __rust_boot_store: &::rust_boot_core::Store,
        ) -> ::std::result::Result<
            ::std::sync::Arc<dyn ::std::any::Any + ::std::marker::Send + ::std::marker::Sync>,
            ::rust_boot_core::ContextError,
        > {
            #(#dep_lets)*
            ::std::result::Result::Ok(
                ::std::sync::Arc::new(#self_ty::new(#(#dep_vars),*))
                    as ::std::sync::Arc<dyn ::std::any::Any + ::std::marker::Send + ::std::marker::Sync>,
            )
        }

        #lc_fn

        // `linkme` emits `#[link_section]`, which the `unsafe_code` lint treats
        // as unsafe usage; allow only that generated attribute so downstream
        // crates can keep `#![deny(unsafe_code)]`.
        #[allow(non_upper_case_globals, unsafe_code)]
        #[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::COMPONENTS)]
        #[linkme(crate = ::rust_boot_core::__private::linkme)]
        static #static_ident: &'static ::rust_boot_core::ComponentDescriptor =
            &::rust_boot_core::ComponentDescriptor {
                type_name: #type_name_expr,
                type_id: || ::std::any::TypeId::of::<#self_ty>(),
                deps: &[
                    #(
                        ::rust_boot_core::Dependency {
                            type_id: || ::std::any::TypeId::of::<#dep_types>(),
                            type_name: || ::std::any::type_name::<#dep_types>(),
                        }
                    ),*
                ],
                make: #make_ident,
                as_lifecycle: #lc_field,
            };
    })
}

/// Binds a struct from the merged configuration as an injectable singleton
/// component (HLD-02 §3, LLD-02 §3.4, LLD-01 §5).
///
/// ```ignore
/// #[config(prefix = "db")]
/// #[derive(serde::Deserialize)]
/// #[serde(default)]
/// pub struct DbConfig {
///     pub url: String,
///     pub max_connections: u32,
/// }
///
/// #[component]
/// impl OrderService {
///     pub fn new(db: Arc<DbConfig>) -> Self { /* ... */ }
/// }
/// ```
///
/// The macro:
/// - passes the struct through unchanged (you must derive
///   `serde::Deserialize` yourself — defaults come from `#[serde(default)]` /
///   `Default`);
/// - adds kebab-case `#[serde(alias = "…")]` attributes to underscore fields,
///   so `max_connections` and `max-connections` both bind (relaxed-binding
///   subset, LLD-02 §3.3);
/// - registers a `rust_boot_core::ConfigComponentDescriptor` into
///   `rust_boot_core::CONFIG_COMPONENTS` via `linkme`;
/// - emits a `make` fn that extracts `prefix`'s subtree into the struct. Config
///   components are constructed **before** regular components, so they can be
///   injected as `Arc<StructName>`.
///
/// Options:
/// - `prefix = "db"` (default: root, `""`).
/// - `strict` — adds `#[serde(deny_unknown_fields)]`, so an unrecognized key in
///   the section is a startup error naming the expected fields instead of a
///   silently ignored value. The macro-generated kebab aliases stay accepted:
///   strictness rejects *unknown* keys, not non-canonical spellings. Opt-in by
///   design: a struct that intentionally ignores extra keys in its section (some
///   are read ad-hoc via `Config::get`) must not use it. Framework-owned schemas
///   (`ContextConfig`, `HttpConfig`, `DataConfig`, `ObservabilityConfig`) are
///   `strict`. Note: `strict` changes what is *tolerated*, not what *binds*; two
///   spellings of one field in one source still fail as a duplicate (serde), not
///   as unknown.
///
/// Config structs are identified by `TypeId`; a config struct and a regular
/// component may not share a type (startup error otherwise, ADR-0008).
///
/// # Dependency contract
///
/// Like `#[component]`, crates using `#[config]` only need `rust-boot-core` (or
/// `rust-boot-framework`). Internal `linkme` paths are mapped via `linkme(crate = ...)`.
#[proc_macro_attribute]
pub fn config(attr: TokenStream, item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as ItemStruct);
    let ConfigAttr { prefix, strict } = match parse_config_attr(attr) {
        Ok(parsed) => parsed,
        Err(e) => return e.to_compile_error().into(),
    };
    match expand_config(input, prefix, strict) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Resolved `#[config]` options.
#[derive(Default)]
struct ConfigAttr {
    prefix: String,
    strict: bool,
}

fn parse_config_attr(attr: TokenStream) -> Result<ConfigAttr, Error> {
    let mut parsed = ConfigAttr::default();
    if attr.is_empty() {
        return Ok(parsed);
    }
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("prefix") {
            let lit: syn::LitStr = meta.value()?.parse()?;
            parsed.prefix = lit.value();
            Ok(())
        } else if meta.path.is_ident("strict") {
            parsed.strict = true;
            Ok(())
        } else {
            Err(meta.error("unknown #[config(…)] option — expected `prefix = \"…\"` or `strict`"))
        }
    });
    parser.parse(attr)?;
    Ok(parsed)
}

fn expand_config(
    mut input: ItemStruct,
    prefix: String,
    strict: bool,
) -> Result<proc_macro2::TokenStream, Error> {
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "#[config] does not support generic structs (v0.1)",
        ));
    }

    let Fields::Named(fields) = &mut input.fields else {
        return Err(Error::new_spanned(
            &input.fields,
            "#[config] requires a struct with named fields",
        ));
    };

    // Relaxed binding (v0.1 subset): accept both snake_case (canonical) and
    // kebab-case file keys. Duplicate aliases are accepted by serde, so this is
    // safe even if the user already spelled one out.
    for field in &mut fields.named {
        let Some(ident) = field.ident.as_ref() else {
            continue;
        };
        let raw = ident.to_string();
        let snake = raw.strip_prefix("r#").unwrap_or(&raw);
        if !snake.contains('_') {
            continue;
        }
        let kebab = snake.replace('_', "-");
        field
            .attrs
            .push(syn::parse_quote!(#[serde(alias = #kebab)]));
    }

    // `strict` = `deny_unknown_fields`: a key that is neither a field, nor a
    // kebab alias of one, nor modelled at all fails startup naming the
    // accepted fields, instead of being silently ignored. Opt-in: a section
    // may legitimately carry keys read ad-hoc via `Config::get(..)`.
    if strict {
        input
            .attrs
            .push(syn::parse_quote!(#[serde(deny_unknown_fields)]));
    }

    let ident = input.ident.clone();
    let static_ident = format_ident!("_RUST_BOOT_CONFIG_{}", ident);
    let make_ident = format_ident!("_rust_boot_config_make_{}", ident);

    Ok(quote! {
        #input

        #[allow(non_snake_case)]
        fn #make_ident(
            __rust_boot_config: &::rust_boot_core::Config,
        ) -> ::std::result::Result<
            ::std::sync::Arc<dyn ::std::any::Any + ::std::marker::Send + ::std::marker::Sync>,
            ::rust_boot_core::ConfigError,
        > {
            let __rust_boot_value: #ident =
                __rust_boot_config.extract_prefix::<#ident>(#prefix)?;
            ::std::result::Result::Ok(::std::sync::Arc::new(__rust_boot_value))
        }

        // See `#[component]`: this allows only linkme's generated `link_section`.
        #[allow(non_upper_case_globals, unsafe_code)]
        #[::rust_boot_core::__private::linkme::distributed_slice(::rust_boot_core::CONFIG_COMPONENTS)]
        #[linkme(crate = ::rust_boot_core::__private::linkme)]
        static #static_ident: &'static ::rust_boot_core::ConfigComponentDescriptor =
            &::rust_boot_core::ConfigComponentDescriptor {
                type_name: ::core::concat!(::core::module_path!(), "::", ::core::stringify!(#ident)),
                prefix: #prefix,
                type_id: || ::std::any::TypeId::of::<#ident>(),
                make: #make_ident,
            };
    })
}

/// Application entry point: builds the tokio runtime and runs the rust-boot
/// bootstrap (build context → start lifecycle → body → stop lifecycle).
///
/// ```ignore
/// #[rust_boot_framework::main]
/// async fn main() {
///     // `ctx: Arc<AppContext>` is in scope
///     let svc = ctx.get::<OrderService>().expect("wired");
/// }
/// ```
///
/// The body races `tokio::signal::ctrl_c()`; on Ctrl-C the body is dropped and
/// stop hooks run (graceful shutdown, HLD-02 §5). v0.1 contract: no arguments,
/// the annotated async body returns `()`; the generated wrapper returns
/// `std::process::ExitCode` (`SUCCESS`, or `FAILURE` = status 1 after printing
/// to stderr).
///
/// `ExitCode` is deliberate, not stylistic: `std::process::exit` skips *all*
/// destructors, including the runtime's. Dropping the runtime is what joins the
/// workers and drops still-pending task futures — so an abandoned task holding a
/// transaction guard would never reach the guard's `Drop`, where ADR-0015 puts the
/// rollback. Returning the code keeps the observable contract (exit status 1) and
/// still unwinds ownership properly. A program that genuinely needs a custom
/// status can call `std::process::exit` itself from the body, accepting that it is
/// then responsible for its own cleanup.
#[proc_macro_attribute]
pub fn main(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as ItemFn);
    match expand_main(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_main(input: ItemFn) -> Result<proc_macro2::TokenStream, Error> {
    if input.sig.asyncness.is_none() {
        return Err(Error::new_spanned(
            input.sig.fn_token,
            "#[rust_boot_framework::main] requires an async fn (it builds the runtime for you)",
        ));
    }
    if !input.sig.inputs.is_empty() {
        return Err(Error::new_spanned(
            &input.sig.inputs,
            "#[rust_boot_framework::main] fn must take no arguments (v0.1)",
        ));
    }
    if let ReturnType::Type(_, ty) = &input.sig.output {
        if !matches!(&**ty, Type::Tuple(t) if t.elems.is_empty()) {
            return Err(Error::new_spanned(
                ty,
                "#[rust_boot_framework::main] body must return () in v0.1; signal failure \
                 from a Lifecycle hook (it surfaces as exit code 1), or call \
                 `rust_boot_framework::run` from your own `fn main() -> Result<..>`",
            ));
        }
    }
    if !input.sig.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.sig.generics,
            "#[rust_boot_framework::main] does not support generics",
        ));
    }

    let vis = &input.vis;
    let name = &input.sig.ident;
    let body = &input.block;

    Ok(quote! {
        // Returns `ExitCode` rather than calling `std::process::exit`: exit
        // terminates the process without running *any* destructors — including
        // the tokio runtime's, whose drop is what joins the worker threads and
        // drops still-pending task futures. A task parked on a `.await` while
        // holding a transaction guard therefore never reaches that guard's
        // `Drop`, and the rollback that increment 6a deliberately put in `Drop`
        // (ADR-0015: the guard never awaits) silently never runs. Returning the
        // code instead keeps the external contract identical (status 1 on
        // failure) while letting the runtime, and everything still owned by it,
        // clean up normally.
        #vis fn #name() -> ::std::process::ExitCode {
            let __rust_boot_rt = match ::rust_boot_core::__private::tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    ::std::eprintln!("rust-boot: failed to build tokio runtime: {e}");
                    return ::std::process::ExitCode::FAILURE;
                }
            };
            let __rust_boot_result = __rust_boot_rt.block_on(::rust_boot_core::run(|ctx| async move {
                #[allow(unused_variables)]
                let ctx = ctx;
                #body
            }));
            // Shut the runtime down *before* reporting: this is the point where
            // outstanding tasks are cancelled and their captured state dropped.
            drop(__rust_boot_rt);
            match __rust_boot_result {
                ::std::result::Result::Ok(()) => ::std::process::ExitCode::SUCCESS,
                ::std::result::Result::Err(e) => {
                    ::std::eprintln!("rust-boot: {e}");
                    ::std::process::ExitCode::FAILURE
                }
            }
        }
    })
}

/// Last path segment of a type (used for the default component/dep idents).
fn type_last_segment(ty: &Type) -> Result<syn::Ident, Error> {
    let Type::Path(tp) = ty else {
        return Err(Error::new_spanned(
            ty,
            "#[component]: expected a named type path (e.g. `OrderService`)",
        ));
    };
    let seg = tp
        .path
        .segments
        .last()
        .ok_or_else(|| Error::new_spanned(ty, "#[component]: empty type path"))?;
    Ok(seg.ident.clone())
}

/// Validates that a constructor parameter is `Arc<T>` and returns `T`.
fn arc_inner_type(ty: &Type) -> Result<Type, Error> {
    let Type::Path(tp) = ty else {
        return Err(arc_err(ty));
    };
    if tp.qself.is_some() {
        return Err(arc_err(ty));
    }
    let seg = tp.path.segments.last().ok_or_else(|| arc_err(ty))?;
    if seg.ident != "Arc" {
        return Err(arc_err(ty));
    }
    let PathArguments::AngleBracketed(ab) = &seg.arguments else {
        return Err(arc_err(ty));
    };
    if ab.args.len() != 1 {
        return Err(arc_err(ty));
    }
    let GenericArgument::Type(inner) = ab.args.first().unwrap() else {
        return Err(arc_err(ty));
    };
    Ok(inner.clone())
}

fn arc_err(ty: &Type) -> Error {
    Error::new_spanned(
        ty,
        "#[component] v0.1: every `new` parameter must be `Arc<T>` where `T` is another \
         `#[component]`, a `#[config]` struct, or `dyn Trait + Send + Sync` registered via \
         `ContextBuilder::register_dyn` (ADR-0019)",
    )
}

// ============================================================================
// #[pre_authorize] on a function/method body (ADR-0020 amendment).
// ============================================================================

/// Declarative authorization guard for any function or method with a body.
///
/// Uses the same predicate DSL as `#[pre_authorize]` on a `#[controller]`
/// route, but checks *inside* the function instead of as a route layer:
///
/// ```ignore
/// #[component]
/// impl ItemService {
///     #[pre_authorize("hasAnyRole('acme-user', 'acme-admin')")]
///     pub async fn find_all(&self) -> Result<Vec<Item>, AppError> { .. }
/// }
/// ```
///
/// The body is rewritten to resolve the request-local `Principal`
/// (`::rust_boot_security::require_principal()`: **401** when absent) and apply
/// the requirement (**403** when the grant is missing) before the original
/// body runs. It is a body rewrite, not a pointcut: only annotated code is
/// guarded, and calls it makes to other methods are not intercepted.
///
/// # Dependency contract
///
/// The annotated crate must depend on `rust-boot-security` (the umbrella
/// `web`/`security` feature pulls it in). The function must return
/// `Result<_, E>` where `E: From<rust_boot_web::AppError>` (`AppError` itself
/// is the common case).
#[proc_macro_attribute]
pub fn pre_authorize(attr: TokenStream, item: TokenStream) -> TokenStream {
    let requirement = match syn::parse::<LitStr>(attr) {
        Ok(lit) => match parse_pre_authorize_expr(&lit) {
            Ok(requirement) => requirement,
            Err(e) => return e.to_compile_error().into(),
        },
        Err(_) => {
            return Error::new(
                proc_macro2::Span::call_site(),
                "#[pre_authorize] expects a single string expression, e.g. \
                 #[pre_authorize(\"hasAnyRole('acme-user','acme-admin')\")]",
            )
            .to_compile_error()
            .into();
        }
    };

    let mut func: ItemFn = match syn::parse(item) {
        Ok(func) => func,
        Err(e) => return e.to_compile_error().into(),
    };

    let guard = requirement.to_tokens();
    let original_body = (*func.block).clone();
    let guarded: syn::Block = syn::parse_quote!({
        // Fail closed: no principal in scope is 401, a missing grant is 403.
        let __rust_boot_principal = ::rust_boot_security::require_principal()?;
        #guard.check(&__rust_boot_principal)?;
        #original_body
    });
    *func.block = guarded;

    quote!(#func).into()
}

// ============================================================================
// #[cacheable] / #[cache_put] / #[cache_evict] (ADR-0029).
// ============================================================================

/// Which cache operation an attribute expresses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CacheKind {
    Cacheable,
    Put,
    Evict,
}

impl CacheKind {
    fn name(self) -> &'static str {
        match self {
            Self::Cacheable => "cacheable",
            Self::Put => "cache_put",
            Self::Evict => "cache_evict",
        }
    }
}

/// Parsed arguments of one cache attribute.
struct CacheAttr {
    cache: String,
    key: Option<syn::Expr>,
    manager: syn::Expr,
    ttl_secs: Option<u64>,
    all_entries: bool,
}

/// Declarative read-through caching for an async method (ADR-0029).
///
/// ```ignore
/// #[cacheable(cache = "users", key = id, manager = self.caches)]
/// async fn find(&self, id: u64) -> Result<User, AppError> { /* ... */ }
/// ```
///
/// On a hit the body is skipped and the cached value returned; on a miss the
/// body runs and its `Ok` value is stored. Cache errors are fail-open (logged,
/// never returned). The key expression is evaluated before the body and must
/// implement `Display`.
///
/// # Dependency contract
///
/// The annotated crate must depend on `rust-boot-cache` and the method must be
/// `async fn ... -> Result<T, E>` with `T: Serialize + DeserializeOwned`.
/// Requires `manager = <expr>` derefing to a `CacheManager`.
///
/// # Ordering
///
/// Place this **above** `#[pre_authorize]`: the guard then wraps the cached
/// body, so a cache hit can never bypass authorization. Stacked cache
/// attributes run their post-body steps inner-first (list the invalidation
/// first, the put second).
#[proc_macro_attribute]
pub fn cacheable(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_cache_macro(CacheKind::Cacheable, attr.into(), item.into())
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

/// Declarative write-through caching: always run the body, store its `Ok`
/// value (ADR-0029).
///
/// ```ignore
/// #[cache_put(cache = "users", key = id, manager = self.caches)]
/// async fn update(&self, id: u64, req: Update) -> Result<User, AppError> { /* ... */ }
/// ```
///
/// Same dependency contract, key rules and ordering rules as
/// [`cacheable`](macro@cacheable).
#[proc_macro_attribute]
pub fn cache_put(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_cache_macro(CacheKind::Put, attr.into(), item.into())
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

/// Declarative cache invalidation: run the body, then evict `key` (or clear
/// the whole cache with `all_entries = true`) (ADR-0029).
///
/// ```ignore
/// #[cache_evict(cache = "users", key = id, manager = self.caches)]
/// async fn delete(&self, id: u64) -> Result<(), AppError> { /* ... */ }
///
/// #[cache_evict(cache = "users", all_entries = true, manager = self.caches)]
/// async fn reload(&self) { /* ... */ }
/// ```
///
/// For `Result` returns eviction happens only on `Ok`; for any other return
/// type it runs after the body returns. `key` is optional with `all_entries`.
#[proc_macro_attribute]
pub fn cache_evict(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_cache_macro(CacheKind::Evict, attr.into(), item.into())
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

fn expand_cache_macro(
    kind: CacheKind,
    attr: proc_macro2::TokenStream,
    item: proc_macro2::TokenStream,
) -> Result<proc_macro2::TokenStream, Error> {
    let mut func: ItemFn = syn::parse2(item)?;
    if func.sig.asyncness.is_none() {
        return Err(Error::new_spanned(
            func.sig.fn_token,
            format!("#[{}] requires an async fn", kind.name()),
        ));
    }
    let attr = parse_cache_attr(attr, kind)?;

    let cache_name = &attr.cache;
    let manager = &attr.manager;
    let ttl = match attr.ttl_secs {
        Some(secs) => quote!(
            ::std::option::Option::Some(::std::time::Duration::from_secs(#secs))
        ),
        None => quote!(::std::option::Option::None),
    };
    let original = (*func.block).clone();
    let cache_expr = quote!((#manager).cache(#cache_name));

    let is_result = matches!(
        &func.sig.output,
        ReturnType::Type(_, ty) if type_ends_with(ty, "Result")
    );
    if kind != CacheKind::Evict && !is_result {
        return Err(Error::new_spanned(
            &func.sig.output,
            format!(
                "#[{}] requires `async fn ... -> Result<T, E>` (T: Serialize + DeserializeOwned)",
                kind.name()
            ),
        ));
    }

    let new_body: syn::Block = match kind {
        CacheKind::Cacheable => {
            let key = cache_key_expr(&attr).expect("validated: cacheable requires key");
            syn::parse_quote!({
                let __rust_boot_cache = #cache_expr;
                let __rust_boot_key = #key;
                if let ::std::option::Option::Some(__rust_boot_hit) =
                    ::rust_boot_cache::__private::get(&*__rust_boot_cache, &__rust_boot_key)
                        .await
                {
                    return ::std::result::Result::Ok(__rust_boot_hit);
                }
                let __rust_boot_result = #original;
                if let ::std::result::Result::Ok(ref __rust_boot_value) = __rust_boot_result {
                    ::rust_boot_cache::__private::put(
                        &*__rust_boot_cache,
                        &__rust_boot_key,
                        __rust_boot_value,
                        #ttl,
                    )
                    .await;
                }
                __rust_boot_result
            })
        }
        CacheKind::Put => {
            let key = cache_key_expr(&attr).expect("validated: cache_put requires key");
            syn::parse_quote!({
                let __rust_boot_cache = #cache_expr;
                let __rust_boot_key = #key;
                let __rust_boot_result = #original;
                if let ::std::result::Result::Ok(ref __rust_boot_value) = __rust_boot_result {
                    ::rust_boot_cache::__private::put(
                        &*__rust_boot_cache,
                        &__rust_boot_key,
                        __rust_boot_value,
                        #ttl,
                    )
                    .await;
                }
                __rust_boot_result
            })
        }
        CacheKind::Evict => {
            let key_binding = attr
                .key
                .as_ref()
                .map(|key| quote!(let __rust_boot_key = ::std::format!("{}", #key);));
            let invalidate = if attr.all_entries {
                quote!(::rust_boot_cache::__private::clear(&*__rust_boot_cache).await;)
            } else {
                quote!(
                    ::rust_boot_cache::__private::evict(
                        &*__rust_boot_cache,
                        &__rust_boot_key,
                    )
                    .await;
                )
            };
            if is_result {
                syn::parse_quote!({
                    let __rust_boot_cache = #cache_expr;
                    #key_binding
                    let __rust_boot_result = #original;
                    if __rust_boot_result.is_ok() {
                        #invalidate
                    }
                    __rust_boot_result
                })
            } else {
                syn::parse_quote!({
                    let __rust_boot_cache = #cache_expr;
                    #key_binding
                    let __rust_boot_result = #original;
                    #invalidate
                    __rust_boot_result
                })
            }
        }
    };
    *func.block = new_body;
    Ok(quote!(#func))
}

/// `let key = format!("{}", expr);` for the macros that take a key.
fn cache_key_expr(attr: &CacheAttr) -> Option<proc_macro2::TokenStream> {
    attr.key
        .as_ref()
        .map(|key| quote!(::std::format!("{}", #key)))
}

/// Whether a type's last path segment is `name` (`Result`, `Option`, …).
fn type_ends_with(ty: &Type, name: &str) -> bool {
    matches!(
        ty,
        Type::Path(path)
            if path.path.segments.last().is_some_and(|s| s.ident == name)
    )
}

fn parse_cache_attr(attr: proc_macro2::TokenStream, kind: CacheKind) -> Result<CacheAttr, Error> {
    let metas =
        syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated.parse2(attr)?;
    let mut cache = None;
    let mut key = None;
    let mut manager = None;
    let mut ttl_secs = None;
    let mut all_entries = false;

    for meta in metas {
        match meta {
            syn::Meta::NameValue(nv) if nv.path.is_ident("cache") => {
                let Some(name) = lit_str(&nv.value) else {
                    return Err(Error::new_spanned(
                        &nv.value,
                        "`cache` expects a string literal, e.g. cache = \"users\"",
                    ));
                };
                set_once(&mut cache, name, &nv, "cache")?;
            }
            syn::Meta::NameValue(nv) if nv.path.is_ident("key") => {
                if key.is_some() {
                    return Err(Error::new_spanned(&nv, "duplicate `key` option"));
                }
                key = Some(nv.value);
            }
            syn::Meta::NameValue(nv) if nv.path.is_ident("manager") => {
                if manager.is_some() {
                    return Err(Error::new_spanned(&nv, "duplicate `manager` option"));
                }
                manager = Some(nv.value);
            }
            syn::Meta::NameValue(nv) if nv.path.is_ident("ttl_secs") => {
                let Some(secs) = lit_u64(&nv.value) else {
                    return Err(Error::new_spanned(
                        &nv.value,
                        "`ttl_secs` expects an integer literal",
                    ));
                };
                set_once(&mut ttl_secs, secs, &nv, "ttl_secs")?;
            }
            syn::Meta::NameValue(nv)
                if nv.path.is_ident("all_entries") || nv.path.is_ident("allEntries") =>
            {
                let Some(flag) = lit_bool(&nv.value) else {
                    return Err(Error::new_spanned(
                        &nv.value,
                        "`all_entries` expects `true` or `false`",
                    ));
                };
                all_entries = flag;
            }
            syn::Meta::Path(path)
                if path.is_ident("all_entries") || path.is_ident("allEntries") =>
            {
                all_entries = true;
            }
            other => {
                return Err(Error::new_spanned(
                    other,
                    format!(
                        "unknown #[{}] option; expected cache = \"…\", key = …, \
                         manager = …, ttl_secs = …, all_entries",
                        kind.name()
                    ),
                ));
            }
        }
    }

    let cache = cache.ok_or_else(|| {
        Error::new(
            proc_macro2::Span::call_site(),
            format!("#[{}] requires `cache = \"name\"`", kind.name()),
        )
    })?;
    let manager = manager.ok_or_else(|| {
        Error::new(
            proc_macro2::Span::call_site(),
            format!(
                "#[{}] requires `manager = <expr>` (an expression derefing to a CacheManager)",
                kind.name()
            ),
        )
    })?;

    if kind == CacheKind::Evict {
        if !all_entries && key.is_none() {
            return Err(Error::new(
                proc_macro2::Span::call_site(),
                "#[cache_evict] requires `key = <expr>` or `all_entries = true`",
            ));
        }
        if all_entries && key.is_some() {
            return Err(Error::new(
                proc_macro2::Span::call_site(),
                "#[cache_evict]: `all_entries = true` clears the cache; drop `key`",
            ));
        }
    } else {
        if key.is_none() {
            return Err(Error::new(
                proc_macro2::Span::call_site(),
                format!("#[{}] requires `key = <expr>`", kind.name()),
            ));
        }
        if all_entries {
            return Err(Error::new(
                proc_macro2::Span::call_site(),
                format!("#[{}] does not support `all_entries`", kind.name()),
            ));
        }
    }

    Ok(CacheAttr {
        cache,
        key,
        manager,
        ttl_secs,
        all_entries,
    })
}

fn set_once<T>(
    slot: &mut Option<T>,
    value: T,
    spanned: &impl ToTokens,
    name: &str,
) -> Result<(), Error> {
    if slot.is_some() {
        return Err(Error::new_spanned(
            spanned,
            format!("duplicate `{name}` option"),
        ));
    }
    *slot = Some(value);
    Ok(())
}

fn lit_str(expr: &syn::Expr) -> Option<String> {
    match expr {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        _ => None,
    }
}

fn lit_u64(expr: &syn::Expr) -> Option<u64> {
    match expr {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(i),
            ..
        }) => i.base10_parse().ok(),
        _ => None,
    }
}

fn lit_bool(expr: &syn::Expr) -> Option<bool> {
    match expr {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Bool(b),
            ..
        }) => Some(b.value),
        _ => None,
    }
}

// ============================================================================
// #[controller] — HTTP route registration over axum (LLD-03 §1/§2).
// ============================================================================

/// Registers an inherent `impl` block as an HTTP controller. Each method tagged
/// with `#[get]`/`#[post]`/`#[put]`/`#[patch]`/`#[delete]("path")` becomes an
/// axum route; components injected via `Inject<T>` (or the `#[inject] T` sugar,
/// rewritten to `Inject<T>`) are hydrated into request `Extension`s from the
/// `AppContext` (ADR-0011 + the ADR-0019 trait-object seam).
///
/// ```ignore
/// #[controller("/orders")]
/// impl OrderController {
///     #[get("/{id}")]
///     async fn get(id: Path<u64>, svc: Inject<OrderService>) -> Result<Json<Order>, AppError> { .. }
///
///     #[post("")]
///     async fn create(repo: Inject<dyn Repo + Send + Sync>) -> Result<Json<Order>, AppError> { .. }
/// }
/// ```
///
/// A route may also carry a Spring-shaped authorization guard, consumed and
/// type-checked here (no runtime expression evaluation):
///
/// ```ignore
/// #[controller("/acme")]
/// impl AcmeController {
///     #[get("/orders")]
///     #[pre_authorize("hasAnyRole('acme-user','acme-admin')")]
///     async fn list(svc: Inject<OrderService>) -> Result<Json<Vec<Order>>, AppError> { .. }
///
///     #[post("")]
///     #[pre_authorize("isAuthenticated()")]
///     async fn create(..) -> .. { .. }
/// }
/// ```
///
/// Supported predicates: `isAuthenticated()`, `hasRole('x')`,
/// `hasAnyRole('x', 'y')`, `hasAuthority('x')`, `hasAnyAuthority('x', 'y')`.
/// Any other expression is a compile error. The macro emits a per-route
/// `route_layer(::rust_boot_security::pre_authorize::authorize)` that reads a
/// [`Principal`](https://docs.rs/rust-boot-security) from request extensions:
/// **401** when absent, **403** when the grant is missing. It does not
/// authenticate — mount
/// `rust_boot_security::middleware::require_authenticated` on the surrounding
/// router/route group.
///
/// Emits a `ControllerDescriptor` into the web-owned `rust_boot_web::CONTROLLERS`
/// `linkme` slice, carrying one `Injection` presence probe per injected type.
/// Handler DI edges are validated at startup (`validate_controllers`,
/// ADR-0011 §Decision.3) — not at `cargo build`, which is impossible across
/// crates (`linkme` assembles at link time, ADR-0014).
///
/// # Dependency contract
///
/// Uses must depend on `rust-boot-web` (or the `rust-boot-framework` `web` feature).
/// Generated `linkme`/`axum` paths route through `::rust_boot_web::__private`,
/// so no direct `linkme`/`axum` dependency is required beyond web itself.
/// A controller that uses `#[pre_authorize]` additionally needs a
/// `rust-boot-security` dependency (the umbrella `web` feature pulls it in).
#[proc_macro_attribute]
pub fn controller(attr: TokenStream, item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as ItemImpl);
    let prefix = match parse_controller_attr(attr) {
        Ok(p) => p,
        Err(e) => return e.to_compile_error().into(),
    };
    match expand_controller(input, prefix) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn parse_controller_attr(attr: TokenStream) -> Result<String, Error> {
    if attr.is_empty() {
        return Ok(String::new());
    }
    let lit: LitStr = syn::parse(attr)?;
    Ok(lit.value())
}

/// HTTP verbs supported as method attributes.
const ROUTE_METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

/// Parsed `#[pre_authorize("…")]` predicate, emitted as a
/// `rust_boot_security::pre_authorize::Requirement` constant expression.
///
/// The DSL is a closed subset of Spring's `@PreAuthorize` string — no SpEL, no
/// method arguments — parsed once at expansion time. `hasRole`/`hasAuthority`
/// fold into the `Any*` variants (one element).
#[derive(Debug, PartialEq, Eq)]
enum PreAuthorize {
    Authenticated,
    AnyRole(Vec<String>),
    AnyAuthority(Vec<String>),
}

impl PreAuthorize {
    /// Emit the requirement expression attached to the route layer.
    fn to_tokens(&self) -> proc_macro2::TokenStream {
        match self {
            Self::Authenticated => quote! {
                ::rust_boot_security::pre_authorize::Requirement::Authenticated
            },
            Self::AnyRole(roles) => quote! {
                ::rust_boot_security::pre_authorize::Requirement::AnyRole(&[#(#roles),*])
            },
            Self::AnyAuthority(authorities) => quote! {
                ::rust_boot_security::pre_authorize::Requirement::AnyAuthority(
                    &[#(#authorities),*],
                )
            },
        }
    }
}

/// Mirror of `rust_boot_security::MAX_GRANT_LEN`. The macro crate cannot depend
/// on the security crate (that would close a dependency cycle), so the bound is
/// duplicated here to reject a grant the runtime would never match.
const MAX_PRE_AUTHORIZE_GRANT_LEN: usize = 128;

/// Parse the body of `#[pre_authorize("…")]` into a [`PreAuthorize`].
fn parse_pre_authorize_attr(attr: &Attribute) -> Result<PreAuthorize, Error> {
    let lit: LitStr = match &attr.meta {
        syn::Meta::List(list) => syn::parse2(list.tokens.clone()).map_err(|_| {
            Error::new_spanned(
                attr,
                "#[pre_authorize] expects a single string expression, e.g. \
                 #[pre_authorize(\"hasAnyRole('acme-user','acme-admin')\")]",
            )
        })?,
        _ => {
            return Err(Error::new_spanned(
                attr,
                "#[pre_authorize] expects a string expression: #[pre_authorize(\"…\")]",
            ))
        }
    };
    parse_pre_authorize_expr(&lit)
}

/// Parse a Spring-shaped predicate string: `predicate('arg', …)`.
fn parse_pre_authorize_expr(lit: &LitStr) -> Result<PreAuthorize, Error> {
    let raw = lit.value();
    let expr = raw.trim();
    let (name, rest) = expr
        .split_once('(')
        .ok_or_else(|| pre_authorize_err(lit, "expected `predicate(…)`"))?;
    let args = rest
        .strip_suffix(')')
        .ok_or_else(|| pre_authorize_err(lit, "unterminated predicate: expected a closing `)`"))?;
    if args.contains('(') || args.contains(')') {
        return Err(pre_authorize_err(
            lit,
            "nested calls are not supported; use a single predicate",
        ));
    }
    match name.trim() {
        "isAuthenticated" => {
            if !args.trim().is_empty() {
                return Err(pre_authorize_err(
                    lit,
                    "isAuthenticated() takes no arguments",
                ));
            }
            Ok(PreAuthorize::Authenticated)
        }
        "hasRole" => Ok(PreAuthorize::AnyRole(vec![parse_single_grant(lit, args)?])),
        "hasAnyRole" => Ok(PreAuthorize::AnyRole(parse_grant_list(lit, args)?)),
        "hasAuthority" => Ok(PreAuthorize::AnyAuthority(vec![parse_single_grant(
            lit, args,
        )?])),
        "hasAnyAuthority" => Ok(PreAuthorize::AnyAuthority(parse_grant_list(lit, args)?)),
        other => Err(pre_authorize_err(
            lit,
            format!(
                "unknown predicate `{other}` — supported: isAuthenticated(), hasRole('…'), \
                 hasAnyRole('…', '…'), hasAuthority('…'), hasAnyAuthority('…', '…')"
            ),
        )),
    }
}

fn pre_authorize_err(lit: &LitStr, msg: impl std::fmt::Display) -> Error {
    Error::new_spanned(lit, msg)
}

fn parse_single_grant(lit: &LitStr, args: &str) -> Result<String, Error> {
    let mut grants = parse_grant_list(lit, args)?;
    if grants.len() != 1 {
        return Err(pre_authorize_err(
            lit,
            "hasRole/hasAuthority take exactly one role; use hasAnyRole/hasAnyAuthority for a list",
        ));
    }
    Ok(grants.remove(0))
}

/// Parse `'a', 'b'` (single or double quotes) into validated grant strings.
fn parse_grant_list(lit: &LitStr, args: &str) -> Result<Vec<String>, Error> {
    let bytes = args.as_bytes();
    let mut grants = Vec::new();
    let mut i = 0;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote != b'\'' && quote != b'"' {
            return Err(pre_authorize_err(
                lit,
                "expected a quoted grant, e.g. hasAnyRole('acme-user', 'acme-admin')",
            ));
        }
        i += 1;
        let start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(pre_authorize_err(lit, "unterminated quoted grant"));
        }
        let grant = &args[start..i];
        i += 1; // closing quote
        grants.push(validate_grant(lit, grant)?);

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] != b',' {
            return Err(pre_authorize_err(
                lit,
                "expected `,` between grants in hasAnyRole/hasAnyAuthority",
            ));
        }
        i += 1;
        // A trailing comma is a typo, not an empty grant.
        if args[i..].trim().is_empty() {
            return Err(pre_authorize_err(lit, "trailing `,` after the last grant"));
        }
    }
    if grants.is_empty() {
        return Err(pre_authorize_err(
            lit,
            "hasAnyRole/hasAnyAuthority need at least one role",
        ));
    }
    Ok(grants)
}

fn validate_grant(lit: &LitStr, raw: &str) -> Result<String, Error> {
    let grant = raw.trim();
    if grant.is_empty() {
        return Err(pre_authorize_err(lit, "role/authority must not be empty"));
    }
    if grant.chars().count() > MAX_PRE_AUTHORIZE_GRANT_LEN {
        return Err(pre_authorize_err(
            lit,
            format!("role/authority exceeds {MAX_PRE_AUTHORIZE_GRANT_LEN} characters"),
        ));
    }
    if let Some(c) = grant.chars().find(|c| c.is_whitespace() || c.is_control()) {
        return Err(pre_authorize_err(
            lit,
            format!("role/authority contains an invalid character {c:?}"),
        ));
    }
    Ok(grant.to_owned())
}

fn expand_controller(
    mut input: ItemImpl,
    prefix: String,
) -> Result<proc_macro2::TokenStream, Error> {
    if input.trait_.is_some() {
        return Err(Error::new_spanned(
            input.impl_token,
            "#[controller] must be applied to an inherent impl block (no trait)",
        ));
    }
    if !input.generics.params.is_empty() {
        return Err(Error::new_spanned(
            &input.generics,
            "#[controller] does not support generic impls (v0.1)",
        ));
    }

    let self_ty: Type = (*input.self_ty).clone();
    let controller_name = type_last_segment(&self_ty)?;
    let name_str = controller_name.to_string();

    // One route discovered on the controller impl. `guard` carries the parsed
    // `#[pre_authorize(…)]` predicate, if the handler declared one.
    struct Route {
        verb: syn::Ident,
        path: LitStr,
        handler: syn::Ident,
        guard: Option<PreAuthorize>,
    }

    let mut routes: Vec<Route> = Vec::new();
    // Deduped injected component types.
    let mut injected: Vec<Type> = Vec::new();

    for item in input.items.iter_mut() {
        let ImplItem::Fn(f) = item else { continue };

        // Find and strip a single route attribute and an optional
        // `#[pre_authorize(…)]` guard. The guard is another helper attribute:
        // consumed here, never resolved by rustc.
        let mut route: Option<(syn::Ident, LitStr)> = None;
        let mut guard: Option<PreAuthorize> = None;
        let mut retained: Vec<Attribute> = Vec::new();
        for attr in f.attrs.clone() {
            if attr.path().is_ident("pre_authorize") {
                if guard.is_some() {
                    return Err(Error::new_spanned(
                        &attr,
                        "#[controller]: a handler has more than one #[pre_authorize] attribute",
                    ));
                }
                guard = Some(parse_pre_authorize_attr(&attr)?);
                continue;
            }
            let is_route = attr
                .path()
                .get_ident()
                .is_some_and(|i| ROUTE_METHODS.iter().any(|m| *i == *m));
            if !is_route {
                retained.push(attr);
                continue;
            }
            if route.is_some() {
                return Err(Error::new_spanned(
                    &attr,
                    "#[controller]: a handler has more than one route attribute",
                ));
            }
            let verb = attr.path().get_ident().unwrap().clone();
            let path = match &attr.meta {
                syn::Meta::List(list) => {
                    syn::parse2::<LitStr>(list.tokens.clone()).map_err(|_| {
                        Error::new_spanned(
                            &attr,
                            format!(
                                "#{verb} expects a single string path, e.g. #[{verb}(\"/{{id}}\")]"
                            ),
                        )
                    })?
                }
                _ => {
                    return Err(Error::new_spanned(
                        &attr,
                        format!("#{verb} expects a path string: #[{verb}(\"/path\")]"),
                    ))
                }
            };
            route = Some((verb, path));
        }
        let Some((verb, path_lit)) = route else {
            // No route: leave any `#[pre_authorize]` on the method. It is a
            // real attribute macro, so it guards the method body itself
            // (e.g. a private helper on the controller).
            continue;
        };
        f.attrs = retained;

        if f.sig.asyncness.is_none() {
            return Err(Error::new_spanned(
                &f.sig,
                "#[controller]: route handlers must be `async fn`",
            ));
        }
        if f.sig.inputs.iter().any(|a| matches!(a, FnArg::Receiver(_))) {
            return Err(Error::new_spanned(
                &f.sig,
                "#[controller]: route handlers must be associated functions (no `self`)",
            ));
        }

        let full_path = format!("{prefix}{}", path_lit.value());
        let path_expr = LitStr::new(&full_path, path_lit.span());
        let method_ident = f.sig.ident.clone();

        // Scan params: `#[inject] T` sugar → rewrite to `Inject<T>` and record T;
        // a bare `Inject<T>` param → record T.
        for arg in f.sig.inputs.iter_mut() {
            let FnArg::Typed(pat_type) = arg else {
                continue;
            };
            let has_sugar = pat_type.attrs.iter().any(|a| a.path().is_ident("inject"));
            if has_sugar {
                let inner: Type = *pat_type.ty.clone();
                pat_type.attrs.retain(|a| !a.path().is_ident("inject"));
                pat_type.ty = syn::parse_quote! { ::rust_boot_web::Inject<#inner> };
                push_unique_type(&mut injected, inner);
            } else if let Some(inner) = inject_inner_type(&pat_type.ty) {
                push_unique_type(&mut injected, inner);
            }
        }

        routes.push(Route {
            verb,
            path: path_expr,
            handler: method_ident,
            guard,
        });
    }

    if routes.is_empty() {
        return Err(Error::new_spanned(
            &input,
            "#[controller]: no route attributes (#[get]/#[post]/#[put]/#[patch]/#[delete]) \
             found on any method",
        ));
    }

    let router_ident = format_ident!("_rust_boot_controller_router_{}", controller_name);
    let static_ident = format_ident!("_RUST_BOOT_CONTROLLER_{}", controller_name);

    // Route table builds. A handler carrying `#[pre_authorize(…)]` gets a
    // per-route `route_layer`: the guard runs before the handler (and before
    // body extraction), so an unauthorized request never reaches it.
    let route_builds = routes.iter().map(|route| {
        let Route {
            verb,
            path,
            handler,
            guard,
        } = route;
        let method_router = quote! {
            ::rust_boot_web::__private::axum::routing::#verb(#self_ty::#handler)
        };
        let method_router = match guard {
            None => method_router,
            Some(requirement) => {
                let requirement = requirement.to_tokens();
                quote! {
                    #method_router.route_layer(
                        ::rust_boot_web::__private::axum::middleware::from_fn_with_state(
                            #requirement,
                            ::rust_boot_security::pre_authorize::authorize,
                        ),
                    )
                }
            }
        };
        quote! {
            __rust_boot_router = __rust_boot_router.route(#path, #method_router);
        }
    });

    // Hydration layers + injection presence probes (deduped).
    let mut layer_builds = Vec::new();
    let mut injection_tokens = Vec::new();
    for ty in &injected {
        let is_dyn = matches!(ty, Type::TraitObject(_));
        let (hydrate, present) = if is_dyn {
            (
                quote! {
                    __rust_boot_ctx.get_dyn::<#ty>()
                        .expect("rust-boot: injected trait object not registered (startup validation gap)")
                },
                quote! { |__ctx| __ctx.get_dyn::<#ty>().is_some() },
            )
        } else {
            (
                quote! {
                    __rust_boot_ctx.get::<#ty>()
                        .expect("rust-boot: injected component not registered (startup validation gap)")
                },
                quote! { |__ctx| __ctx.get::<#ty>().is_some() },
            )
        };
        layer_builds.push(quote! {
            __rust_boot_router = __rust_boot_router.layer(
                ::rust_boot_web::__private::axum::Extension(#hydrate),
            );
        });
        injection_tokens.push(quote! {
            ::rust_boot_web::Injection {
                display: || ::std::any::type_name::<#ty>(),
                type_id: || ::std::any::TypeId::of::<#ty>(),
                present: #present,
            }
        });
    }

    Ok(quote! {
        #input

        #[allow(non_snake_case, missing_docs)]
        fn #router_ident(
            __rust_boot_ctx: &::rust_boot_core::AppContext,
        ) -> ::rust_boot_web::__private::axum::Router<::rust_boot_web::AppState> {
            let mut __rust_boot_router = ::rust_boot_web::__private::axum::Router::new();
            #(#route_builds)*
            #(#layer_builds)*
            __rust_boot_router
        }

        // See `#[component]`: this allows only linkme's generated `link_section`.
        #[allow(non_upper_case_globals, missing_docs, unsafe_code)]
        #[::rust_boot_web::__private::linkme::distributed_slice(::rust_boot_web::CONTROLLERS)]
        #[linkme(crate = ::rust_boot_web::__private::linkme)]
        static #static_ident: ::rust_boot_web::ControllerDescriptor =
            ::rust_boot_web::ControllerDescriptor::new(
                #name_str,
                &[#(#injection_tokens),*],
                #router_ident,
            );
    })
}

/// Push `ty` unless an identical token stream is already present (injected types
/// deduped across a controller's handlers).
fn push_unique_type(vec: &mut Vec<Type>, ty: Type) {
    let rendered = ty.to_token_stream().to_string();
    if !vec
        .iter()
        .any(|t| t.to_token_stream().to_string() == rendered)
    {
        vec.push(ty);
    }
}

/// If `ty` is `Inject<T>`, return `T`.
fn inject_inner_type(ty: &Type) -> Option<Type> {
    let Type::Path(tp) = ty else {
        return None;
    };
    if tp.qself.is_some() {
        return None;
    }
    let seg = tp.path.segments.last()?;
    if seg.ident != "Inject" {
        return None;
    }
    let PathArguments::AngleBracketed(ab) = &seg.arguments else {
        return None;
    };
    match ab.args.first()? {
        GenericArgument::Type(inner) => Some(inner.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod pre_authorize_parse_tests {
    use super::*;

    fn parse(raw: &str) -> Result<PreAuthorize, Error> {
        parse_pre_authorize_expr(&LitStr::new(raw, proc_macro2::Span::call_site()))
    }

    #[test]
    fn parses_supported_predicates() {
        assert_eq!(
            parse("isAuthenticated()").unwrap(),
            PreAuthorize::Authenticated
        );
        assert_eq!(
            parse("hasRole('admin')").unwrap(),
            PreAuthorize::AnyRole(vec!["admin".into()])
        );
        assert_eq!(
            parse("hasAnyRole('acme-user','acme-admin')").unwrap(),
            PreAuthorize::AnyRole(vec!["acme-user".into(), "acme-admin".into()])
        );
        assert_eq!(
            parse("hasAnyAuthority('orders:read', 'orders:write')").unwrap(),
            PreAuthorize::AnyAuthority(vec!["orders:read".into(), "orders:write".into()])
        );
        // Single or double quotes, surrounding whitespace, and `ROLE_` prefixes
        // are all accepted (normalization happens in `Principal`).
        assert_eq!(
            parse(" hasAnyRole( \"ROLE_acme-user\" ) ").unwrap(),
            PreAuthorize::AnyRole(vec!["ROLE_acme-user".into()])
        );
    }

    #[test]
    fn rejects_unknown_or_malformed_predicates() {
        for raw in [
            "",
            "hasAnyRole",
            "hasAnyRole()",
            "hasAnyRole('a'",
            "hasAnyRole(a)",
            "hasAnyRole('a') and hasRole('b')",
            "isAuthenticated('x')",
            "hasRole('a','b')",
            "hasAnyRole('a' 'b')",
            "hasAnyRole('')",
            "hasAnyRole('two words')",
            "hasAnyRole('a',)",
            "hasAnyRole('a', 'b',)",
        ] {
            assert!(parse(raw).is_err(), "expected `{raw}` to be rejected");
        }
    }

    #[test]
    fn renders_requirement_constants() {
        let tokens = PreAuthorize::AnyRole(vec!["acme-user".into()])
            .to_tokens()
            .to_string();
        assert!(tokens.contains("AnyRole"), "{tokens}");
        assert!(tokens.contains("\"acme-user\""), "{tokens}");

        let tokens = PreAuthorize::Authenticated.to_tokens().to_string();
        assert!(tokens.contains("Requirement :: Authenticated"), "{tokens}");
    }
}

#[cfg(test)]
mod cache_parse_tests {
    use super::*;
    use quote::quote;

    fn parse(ts: proc_macro2::TokenStream, kind: CacheKind) -> Result<CacheAttr, Error> {
        parse_cache_attr(ts, kind)
    }

    #[test]
    fn parses_full_attribute() {
        let a = parse(
            quote!(
                cache = "users",
                key = id,
                manager = self.caches,
                ttl_secs = 60
            ),
            CacheKind::Cacheable,
        )
        .unwrap();
        assert_eq!(a.cache, "users");
        assert!(a.key.is_some());
        assert_eq!(a.ttl_secs, Some(60));
        assert!(!a.all_entries);
    }

    #[test]
    fn key_accepts_any_expression() {
        for key in [
            quote!(isbn),
            quote!(isbn.raw_number),
            quote!(some_type::hash(&isbn)),
            quote!(format!("book:{}", isbn)),
        ] {
            let a = parse(
                quote!(cache = "books", manager = caches, key = #key),
                CacheKind::Cacheable,
            )
            .unwrap();
            assert!(a.key.is_some(), "{key}");
        }
    }

    #[test]
    fn evict_all_entries_has_no_key() {
        let a = parse(
            quote!(cache = "books", manager = caches, all_entries = true),
            CacheKind::Evict,
        )
        .unwrap();
        assert!(a.all_entries);
        assert!(a.key.is_none());

        // flag form
        let a = parse(
            quote!(cache = "books", manager = caches, all_entries),
            CacheKind::Evict,
        )
        .unwrap();
        assert!(a.all_entries);
    }

    #[test]
    fn cacheable_requires_key() {
        assert!(parse(quote!(cache = "u", manager = m), CacheKind::Cacheable).is_err());
    }

    #[test]
    fn evict_requires_key_or_all_entries() {
        assert!(parse(quote!(cache = "u", manager = m), CacheKind::Evict).is_err());
        assert!(
            parse(
                quote!(cache = "u", manager = m, all_entries = true, key = id),
                CacheKind::Evict
            )
            .is_err(),
            "all_entries and key are mutually exclusive"
        );
    }

    #[test]
    fn requires_cache_and_manager() {
        assert!(parse(quote!(key = id, manager = m), CacheKind::Cacheable).is_err());
        assert!(parse(quote!(cache = "u", key = id), CacheKind::Cacheable).is_err());
    }

    #[test]
    fn duplicate_option_is_rejected() {
        assert!(parse(
            quote!(cache = "a", cache = "b", key = id, manager = m),
            CacheKind::Cacheable
        )
        .is_err());
    }

    #[test]
    fn unknown_option_is_rejected() {
        assert!(parse(
            quote!(cache = "a", key = id, manager = m, bogus = 1),
            CacheKind::Cacheable
        )
        .is_err());
    }

    #[test]
    fn all_entries_is_evict_only() {
        assert!(parse(
            quote!(cache = "a", key = id, manager = m, all_entries = true),
            CacheKind::Put
        )
        .is_err());
    }
}
