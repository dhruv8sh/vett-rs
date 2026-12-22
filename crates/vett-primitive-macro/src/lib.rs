//! `#[primitive]` turns an async function into a registered vett primitive.
//!
//! Every rule that can be checked at compile time is checked here, with an error pointing at
//! the offending token: a mutating primitive without a preview, a missing doc comment, a
//! wrong signature, an unknown capability.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{
    Attribute, Error, Expr, ExprLit, FnArg, GenericArgument, Ident, ItemFn, Lit, LitStr, Meta,
    Path, PathArguments, ReturnType, Type, parse_macro_input,
};

/// Capability names, kept in step with `vett_engine::caps::CAP_NAMES` by a test there.
const CAPS: &[&str] = &[
    "forge_read",
    "forge_write",
    "vcs_read",
    "vcs_write",
    "store_read",
    "store_write",
    "fs_read",
    "fs_write",
    "agent",
    "build",
    "exec",
    "plugin",
    "ui",
];
const EFFECTS: &[&str] = &["read", "write", "external", "destructive"];

struct Args {
    ns: LitStr,
    name: Option<LitStr>,
    caps: Vec<Ident>,
    effect: Ident,
    preview: Option<Path>,
    boxed: bool,
}

fn parse_args(attr: TokenStream) -> syn::Result<Args> {
    let mut ns = None;
    let mut name = None;
    let mut caps = None;
    let mut effect = None;
    let mut preview = None;
    let mut boxed = false;
    let parser = syn::meta::parser(|m| {
        if m.path.is_ident("ns") {
            ns = Some(m.value()?.parse::<LitStr>()?);
        } else if m.path.is_ident("name") {
            name = Some(m.value()?.parse::<LitStr>()?);
        } else if m.path.is_ident("caps") {
            let v = m.value()?;
            let mut list = Vec::new();
            loop {
                let id: Ident = v.parse()?;
                let lower = id.to_string().to_ascii_lowercase();
                if lower != "none" && !CAPS.contains(&lower.as_str()) {
                    return Err(Error::new(
                        id.span(),
                        format!("unknown capability `{id}`; known: {}", CAPS.join(", ")),
                    ));
                }
                list.push(id);
                if v.peek(syn::Token![|]) {
                    v.parse::<syn::Token![|]>()?;
                } else {
                    break;
                }
            }
            caps = Some(list);
        } else if m.path.is_ident("effect") {
            let id: Ident = m.value()?.parse()?;
            if !EFFECTS.contains(&id.to_string().to_ascii_lowercase().as_str()) {
                return Err(Error::new(
                    id.span(),
                    format!("unknown effect `{id}`; known: {}", EFFECTS.join(", ")),
                ));
            }
            effect = Some(id);
        } else if m.path.is_ident("preview") {
            preview = Some(m.value()?.parse::<Path>()?);
        } else if m.path.is_ident("boxed") {
            boxed = true;
        } else {
            return Err(m.error("expected one of: ns, name, caps, effect, preview, boxed"));
        }
        Ok(())
    });
    syn::parse::Parser::parse(parser, attr)?;
    let site = Span::call_site();
    Ok(Args {
        ns: ns.ok_or_else(|| Error::new(site, "missing `ns = \"...\"`"))?,
        name,
        caps: caps
            .ok_or_else(|| Error::new(site, "missing `caps = ...` (use `caps = none` for none)"))?,
        effect: effect.ok_or_else(|| {
            Error::new(
                site,
                "missing `effect = read | write | external | destructive`",
            )
        })?,
        preview,
        boxed,
    })
}

fn valid_segment(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_lowercase())
        && c.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

fn doc_of(attrs: &[Attribute]) -> String {
    let lines: Vec<String> = attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .filter_map(|a| match &a.meta {
            Meta::NameValue(nv) => match &nv.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }) => Some(s.value()),
                _ => None,
            },
            _ => None,
        })
        .map(|l| l.strip_prefix(' ').unwrap_or(&l).trim_end().to_owned())
        .collect();
    lines.join("\n").trim().to_owned()
}

/// `Result<R, E>` → `R`.
fn ok_type(ret: &ReturnType) -> syn::Result<&Type> {
    let err = || Error::new(ret.span(), "a primitive returns `Result<T, PrimError>`");
    let ReturnType::Type(_, ty) = ret else {
        return Err(err());
    };
    let Type::Path(tp) = &**ty else {
        return Err(err());
    };
    let seg = tp.path.segments.last().ok_or_else(err)?;
    if seg.ident != "Result" {
        return Err(err());
    }
    let PathArguments::AngleBracketed(ab) = &seg.arguments else {
        return Err(err());
    };
    let mut it = ab.args.iter();
    match (it.next(), it.next()) {
        (Some(GenericArgument::Type(t)), Some(_)) => Ok(t),
        _ => Err(err()),
    }
}

/// Marks an async fn as a vett primitive.
///
/// ```ignore
/// /// List open pull requests in the focused projects.
/// #[primitive(ns = "pr", name = "list", caps = forge_read, effect = read)]
/// async fn pr_list(cx: &Cx, args: PrQuery) -> Result<Vec<Pr>, PrimError> { ... }
///
/// /// Remove a worktree and its directory.
/// #[primitive(ns = "worktree", caps = vcs_write, effect = destructive, preview = remove_preview)]
/// async fn worktree_remove(cx: &Cx, args: Remove) -> Result<(), PrimError> { ... }
/// ```
///
/// Generates `const PR_LIST: PrimitiveDef` (the upper-cased function name). Collect them in a
/// `pub const PRIMITIVES: &[PrimitiveDef] = &[PR_LIST, ...];` and register with
/// `Registry::builder().add_static(PRIMITIVES)`.
#[proc_macro_attribute]
pub fn primitive(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = match parse_args(attr) {
        Ok(a) => a,
        Err(e) => return e.to_compile_error().into(),
    };
    let func = parse_macro_input!(item as ItemFn);
    match expand_primitive(&args, &func) {
        Ok(t) => t.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Everything `#[primitive]` validated, ready to emit.
struct Plan<'a> {
    func: &'a ItemFn,
    ns: String,
    name: String,
    full: String,
    doc: String,
    effect: Ident,
    arg_ty: Option<&'a Type>,
    ret_ty: &'a Type,
}

fn expand_primitive(a: &Args, func: &ItemFn) -> syn::Result<TokenStream2> {
    let plan = plan(a, func)?;
    Ok(emit(a, &plan))
}

/// Checks every compile-time rule; the first broken one is the error.
fn plan<'a>(a: &Args, func: &'a ItemFn) -> syn::Result<Plan<'a>> {
    let sig = &func.sig;
    if sig.asyncness.is_none() {
        return Err(Error::new(
            sig.fn_token.span(),
            "a primitive is an `async fn`",
        ));
    }
    if !sig.generics.params.is_empty() {
        return Err(Error::new(
            sig.generics.span(),
            "a primitive cannot be generic",
        ));
    }
    let doc = doc_of(&func.attrs);
    if doc.is_empty() {
        return Err(Error::new(
            sig.ident.span(),
            "document the primitive: its doc comment is its description",
        ));
    }
    let ns = a.ns.value();
    if !ns.split('.').all(valid_segment) {
        return Err(Error::new(
            a.ns.span(),
            "namespace segments are `[a-z][a-z0-9_]*`",
        ));
    }
    if ns == "plugin" || ns.starts_with("plugin.") {
        return Err(Error::new(
            a.ns.span(),
            "namespace `plugin` is reserved for plugins",
        ));
    }
    let fn_name = sig.ident.to_string();
    let name = match &a.name {
        Some(n) => n.value(),
        None => fn_name
            .strip_prefix(&format!("{}_", ns.replace('.', "_")))
            .unwrap_or(&fn_name)
            .to_owned(),
    };
    if !valid_segment(&name) {
        let span = a.name.as_ref().map_or(sig.ident.span(), LitStr::span);
        return Err(Error::new(span, "a primitive name is `[a-z][a-z0-9_]*`"));
    }
    let effect_s = a.effect.to_string().to_ascii_lowercase();
    match (&a.preview, effect_s != "read") {
        (None, true) => {
            return Err(Error::new(
                a.effect.span(),
                format!(
                    "a `{effect_s}` primitive needs `preview = some_fn`: dry-run and confirmation show it"
                ),
            ));
        }
        (Some(p), false) => {
            return Err(Error::new(
                p.span(),
                "a `read` primitive has no preview: it already changes nothing",
            ));
        }
        _ => {}
    }
    // Parameters: (cx: &Cx) or (cx: &Cx, args: A).
    let inputs: Vec<&FnArg> = sig.inputs.iter().collect();
    let arg_ty: Option<&Type> = match inputs.as_slice() {
        [FnArg::Typed(cx)] | [FnArg::Typed(cx), _] if !matches!(*cx.ty, Type::Reference(_)) => {
            return Err(Error::new(cx.ty.span(), "the first parameter is `cx: &Cx`"));
        }
        [FnArg::Typed(_)] => None,
        [FnArg::Typed(_), FnArg::Typed(arg)] => Some(&arg.ty),
        _ => {
            return Err(Error::new(
                sig.inputs.span(),
                "a primitive takes `(cx: &Cx)` or `(cx: &Cx, args: Args)`",
            ));
        }
    };
    let ret_ty = ok_type(&sig.output)?;
    let effect = format_ident!(
        "{}",
        match effect_s.as_str() {
            "read" => "Read",
            "write" => "Write",
            "external" => "External",
            _ => "Destructive",
        },
        span = a.effect.span()
    );
    Ok(Plan {
        func,
        full: format!("{ns}.{name}"),
        ns,
        name,
        doc,
        effect,
        arg_ty,
        ret_ty,
    })
}

fn caps_expr(caps: &[Ident]) -> TokenStream2 {
    caps.iter()
        .fold(quote!(::vett_engine::Caps::empty()), |acc, c| {
            let lower = c.to_string().to_ascii_lowercase();
            if lower == "none" {
                acc
            } else {
                let up = format_ident!("{}", lower.to_ascii_uppercase(), span = c.span());
                quote!(#acc.union(::vett_engine::Caps::#up))
            }
        })
}

/// The gated body the entry point runs.
fn emit_run(a: &Args, plan: &Plan<'_>, run: &Ident, konst: &Ident, a_ty: &Type) -> TokenStream2 {
    let p = quote!(::vett_engine::__private);
    let ident = &plan.func.sig.ident;
    let ret_ty = plan.ret_ty;
    let has_args = plan.arg_ty.is_some();
    let live_call = if has_args {
        quote!(#ident(&cx, a))
    } else {
        quote!({ let () = a; #ident(&cx) })
    };
    let preview_arm = if let Some(pv) = &a.preview {
        let pcall = if has_args {
            quote!(#pv(&cx, &a))
        } else {
            quote!(#pv(&cx))
        };
        quote! {
            route => #p::run_preview::<#ret_ty, _>(meta, &cx, route, async {
                #p::to_json(&#pcall.await?)
            }).await,
        }
    } else {
        quote! {
            _ => ::core::result::Result::Err(#p::PrimError::internal("read primitive routed to preview")),
        }
    };
    let span = ident.span();
    let send_check = quote_spanned! {span=>
        const _: () = {
            fn __assert_send<T: ::core::marker::Send>(_: &T) {}
            #[allow(unreachable_code, unused)]
            fn __check(cx: #p::Cx, a: #a_ty) {
                let f = #run(cx, a);
                __assert_send(&f);
            }
        };
    };
    quote! {
        #[doc(hidden)]
        #[allow(non_snake_case, clippy::all, clippy::pedantic)]
        async fn #run(cx: #p::Cx, a: #a_ty) -> ::core::result::Result<#p::Outcome<#ret_ty>, #p::PrimError> {
            let meta = #konst.meta();
            match #p::gate(meta, &cx)? {
                #p::Route::Live => #p::run_live(meta, &cx, #live_call).await,
                #preview_arm
            }
        }

        #send_check
    }
}

fn emit(a: &Args, plan: &Plan<'_>) -> TokenStream2 {
    let p = quote!(::vett_engine::__private);
    let func = plan.func;
    let fn_name = func.sig.ident.to_string();
    let vis = &func.vis;
    let konst = format_ident!("{}", fn_name.to_ascii_uppercase());
    let run = format_ident!("__vett_run_{}", fn_name);
    let call = format_ident!("__vett_call_{}", fn_name);
    let unit: Type = syn::parse_quote!(());
    let a_ty = plan.arg_ty.unwrap_or(&unit);
    let Plan {
        ns,
        name,
        full,
        doc,
        effect,
        ..
    } = plan;
    let caps = caps_expr(&a.caps);
    let has_preview = a.preview.is_some();
    let boxed = a.boxed;
    let run_fn = emit_run(a, plan, &run, &konst, a_ty);
    let body = quote! {
        let a: #a_ty = #p::decode_json(v, #full)?;
        #run(cx, a).await?.into_json()
    };
    let call_body = if boxed {
        quote!(#p::stack(::std::boxed::Box::pin(async move { #body })))
    } else {
        quote!(#p::stack(async move { #body }))
    };
    // The contract requires `async`, so a primitive without an await is not a smell.
    quote! {
        #[allow(clippy::unused_async)]
        #func

        #run_fn

        #[doc(hidden)]
        #[allow(non_snake_case, clippy::all, clippy::pedantic)]
        fn #call(cx: #p::Cx, v: #p::serde_json::Value) -> ::vett_engine::registry::PrimFuture {
            #call_body
        }

        #[doc = concat!("The registry entry for `", #full, "`.")]
        #vis const #konst: ::vett_engine::PrimitiveDef = ::vett_engine::PrimitiveDef {
            ns: #ns,
            name: #name,
            full: #full,
            doc: #doc,
            caps: #caps,
            effect: ::vett_engine::Effect::#effect,
            has_preview: #has_preview,
            boxed: #boxed,
            call: #call,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments() {
        assert!(valid_segment("pr"));
        assert!(valid_segment("a1_b"));
        assert!(!valid_segment("1a"));
        assert!(!valid_segment("A"));
        assert!(!valid_segment(""));
    }
}
