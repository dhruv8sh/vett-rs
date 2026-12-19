//! `#[primitive]` turns an async function into a registered vett primitive;
//! `#[derive(LuauType)]` gives a type its Luau type name for generated stubs.
//!
//! Every rule that can be checked at compile time is checked here, with an error pointing at
//! the offending token: a mutating primitive without a preview, a missing doc comment, a
//! wrong signature, an unknown capability.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{
    Attribute, Data, DeriveInput, Error, Expr, ExprLit, Fields, FnArg, GenericArgument, Ident,
    ItemFn, Lit, LitStr, Meta, Path, PathArguments, ReturnType, Type, parse_macro_input,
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
            "document the primitive: its doc comment becomes the Luau docs",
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

/// The gated body both entry points share.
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
    let bind = format_ident!("__vett_bind_{}", fn_name);
    let unit: Type = syn::parse_quote!(());
    let a_ty = plan.arg_ty.unwrap_or(&unit);
    let ret_ty = plan.ret_ty;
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

        ::vett_engine::__if_luau! {
            #[doc(hidden)]
            #[allow(non_snake_case, clippy::all, clippy::pedantic)]
            fn #bind(
                lua: &#p::mlua::Lua,
                def: &'static #p::PrimitiveDef,
            ) -> #p::mlua::Result<#p::mlua::Function> {
                lua.create_async_function(move |lua, args: #p::mlua::Value| async move {
                    let cx = #p::cx_for(&lua)?;
                    let a: #a_ty = #p::decode(&lua, args, def.full).map_err(#p::into_lua_err)?;
                    let out = #run(cx, a).await.map_err(#p::into_lua_err)?;
                    #p::encode_outcome(&lua, out)
                })
            }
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
            args_type: <#a_ty as ::vett_engine::LuauType>::luau_type,
            ret_type: <#ret_ty as ::vett_engine::LuauType>::luau_type,
            call: #call,
            bind_lua: ::vett_engine::__bind_field!(#bind),
        };
    }
}

// ---------------------------------------------------------------- derive(LuauType)
//
// The Luau type mirrors what serde reads and writes, for every representation serde has:
// renames, defaults, skipped and flattened fields, the four enum encodings (external,
// internal `tag`, adjacent `tag` + `content`, `untagged`), `transparent` and `into`/`from`.

#[derive(Clone, Copy)]
enum Case {
    None,
    Snake,
    Camel,
    Pascal,
    Lower,
    Upper,
    ScreamingSnake,
    Kebab,
    ScreamingKebab,
}

fn parse_case(s: &LitStr) -> syn::Result<Case> {
    Ok(match s.value().as_str() {
        "snake_case" => Case::Snake,
        "camelCase" => Case::Camel,
        "PascalCase" => Case::Pascal,
        "lowercase" => Case::Lower,
        "UPPERCASE" => Case::Upper,
        "SCREAMING_SNAKE_CASE" => Case::ScreamingSnake,
        "kebab-case" => Case::Kebab,
        "SCREAMING-KEBAB-CASE" => Case::ScreamingKebab,
        other => {
            return Err(Error::new(
                s.span(),
                format!("unknown rename_all = \"{other}\""),
            ));
        }
    })
}

/// Splits `snake_case` and `PascalCase` alike into lowercase words.
fn words(ident: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in ident.chars() {
        if ch == '_' {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else if ch.is_ascii_uppercase() && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            cur.push(ch.to_ascii_lowercase());
        } else {
            cur.push(ch.to_ascii_lowercase());
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        .unwrap_or_default()
}

fn apply_case(ident: &str, case: Case) -> String {
    let w = words(ident);
    match case {
        Case::None => ident.to_owned(),
        Case::Snake => w.join("_"),
        Case::Kebab => w.join("-"),
        Case::Lower => w.concat(),
        Case::Upper => w.concat().to_ascii_uppercase(),
        Case::ScreamingSnake => w.join("_").to_ascii_uppercase(),
        Case::ScreamingKebab => w.join("-").to_ascii_uppercase(),
        Case::Pascal => w.iter().map(|s| capitalize(s)).collect(),
        Case::Camel => w
            .iter()
            .enumerate()
            .map(|(i, s)| if i == 0 { s.clone() } else { capitalize(s) })
            .collect(),
    }
}

/// The serde attributes that change the shape of the data.
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors serde's independent flags"
)]
#[derive(Default)]
struct SerdeAttrs {
    rename: Option<String>,
    rename_all: Option<Case>,
    /// The field may be missing on input (`default`) or output (`skip_serializing_if`).
    may_be_absent: bool,
    skip: bool,
    flatten: bool,
    transparent: bool,
    untagged: bool,
    tag: Option<String>,
    content: Option<String>,
    /// `into`, `from` or `try_from`: the type that is really on the wire.
    proxy: Option<Type>,
}

/// `rename = "x"` or `rename(serialize = "x", deserialize = "y")` (the deserialize name wins:
/// scripts mostly pass values in).
fn rename_value(m: &syn::meta::ParseNestedMeta<'_>) -> syn::Result<String> {
    if m.input.peek(syn::Token![=]) {
        return Ok(m.value()?.parse::<LitStr>()?.value());
    }
    let mut out = None;
    m.parse_nested_meta(|n| {
        let v = n.value()?.parse::<LitStr>()?.value();
        if n.path.is_ident("deserialize") || out.is_none() {
            out = Some(v);
        }
        Ok(())
    })?;
    out.ok_or_else(|| m.error("empty rename"))
}

fn serde_attrs(attrs: &[Attribute]) -> syn::Result<SerdeAttrs> {
    let mut s = SerdeAttrs::default();
    for a in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        a.parse_nested_meta(|m| {
            let p = &m.path;
            if p.is_ident("rename") {
                s.rename = Some(rename_value(&m)?);
            } else if p.is_ident("rename_all") {
                if m.input.peek(syn::Token![=]) {
                    s.rename_all = Some(parse_case(&m.value()?.parse::<LitStr>()?)?);
                } else {
                    m.parse_nested_meta(|n| {
                        let c = parse_case(&n.value()?.parse::<LitStr>()?)?;
                        if n.path.is_ident("deserialize") || s.rename_all.is_none() {
                            s.rename_all = Some(c);
                        }
                        Ok(())
                    })?;
                }
            } else if p.is_ident("default") {
                s.may_be_absent = true;
                if m.input.peek(syn::Token![=]) {
                    m.value()?.parse::<LitStr>()?;
                }
            } else if p.is_ident("skip_serializing_if") {
                s.may_be_absent = true;
                m.value()?.parse::<LitStr>()?;
            } else if p.is_ident("skip") || p.is_ident("skip_deserializing") {
                s.skip = true;
            } else if p.is_ident("flatten") {
                s.flatten = true;
            } else if p.is_ident("transparent") {
                s.transparent = true;
            } else if p.is_ident("untagged") {
                s.untagged = true;
            } else if p.is_ident("tag") {
                s.tag = Some(m.value()?.parse::<LitStr>()?.value());
            } else if p.is_ident("content") {
                s.content = Some(m.value()?.parse::<LitStr>()?.value());
            } else if p.is_ident("into") || p.is_ident("from") || p.is_ident("try_from") {
                let ty: Type = m.value()?.parse::<LitStr>()?.parse()?;
                // `into` describes what is written; prefer it, else what is read.
                if p.is_ident("into") || s.proxy.is_none() {
                    s.proxy = Some(ty);
                }
            } else if m.input.peek(syn::Token![=]) {
                // with, serialize_with, bound, alias, ...: same shape.
                let _: Expr = m.value()?.parse()?;
            } else if m.input.peek(syn::token::Paren) {
                m.parse_nested_meta(|n| {
                    if n.input.peek(syn::Token![=]) {
                        let _: Expr = n.value()?.parse()?;
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })?;
    }
    Ok(s)
}

/// Luau's reserved words: not usable as bare table keys.
const LUAU_KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

fn is_luau_ident(s: &str) -> bool {
    if LUAU_KEYWORDS.contains(&s) {
        return false;
    }
    let mut c = s.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn key_of(name: &str) -> String {
    if is_luau_ident(name) {
        name.to_owned()
    } else {
        format!("[\"{}\"]", name.replace('"', "\\\""))
    }
}

fn luau_of(ty: &Type) -> TokenStream2 {
    quote!(<#ty as ::vett_engine::LuauType>::luau_type())
}

/// An expression building `{ k: T, ... } & Flat & ...` for named fields. `prefix` entries
/// (an internal tag) come first. `default_all` marks every field as possibly absent.
fn table_type(
    fields: &syn::FieldsNamed,
    case: Case,
    default_all: bool,
    prefix: &[String],
) -> syn::Result<TokenStream2> {
    let mut parts = Vec::new();
    let mut flats = Vec::new();
    for p in prefix {
        parts.push(quote!(::std::string::String::from(#p)));
    }
    for field in &fields.named {
        let fa = serde_attrs(&field.attrs)?;
        if fa.skip {
            continue;
        }
        let ty = fa.proxy.as_ref().unwrap_or(&field.ty);
        if fa.flatten {
            flats.push(luau_of(ty));
            continue;
        }
        let ident = field.ident.as_ref().expect("named field").to_string();
        let ident = ident.strip_prefix("r#").unwrap_or(&ident).to_owned();
        let key = key_of(&fa.rename.unwrap_or_else(|| apply_case(&ident, case)));
        let maybe = fa.may_be_absent || default_all;
        parts.push(quote! {{
            let t = <#ty as ::vett_engine::LuauType>::luau_type();
            if #maybe && !<#ty as ::vett_engine::LuauType>::optional() {
                if t.contains('|') || t.contains('&') { format!("{}: ({})?", #key, t) } else { format!("{}: {}?", #key, t) }
            } else {
                format!("{}: {}", #key, t)
            }
        }});
    }
    Ok(quote! {{
        let parts: ::std::vec::Vec<::std::string::String> = ::std::vec![#(#parts),*];
        let flats: ::std::vec::Vec<::std::string::String> = ::std::vec![#(::std::string::String::from(#flats)),*]
            .into_iter()
            .map(|f: ::std::string::String| if f.contains(" | ") { format!("({f})") } else { f })
            .collect();
        let table = if parts.is_empty() { ::std::string::String::from("{}") } else { format!("{{ {} }}", parts.join(", ")) };
        if flats.is_empty() {
            table
        } else if parts.is_empty() {
            flats.join(" & ")
        } else {
            ::std::iter::once(table).chain(flats).collect::<::std::vec::Vec<_>>().join(" & ")
        }
    }})
}

/// The payload of one variant, without its tag.
fn variant_payload(v: &syn::Variant, va: &SerdeAttrs) -> syn::Result<Option<TokenStream2>> {
    Ok(match &v.fields {
        Fields::Unit => None,
        Fields::Named(f) => Some(table_type(
            f,
            va.rename_all.unwrap_or(Case::None),
            false,
            &[],
        )?),
        Fields::Unnamed(f) if f.unnamed.len() == 1 => {
            let l = luau_of(&f.unnamed[0].ty);
            Some(quote!(::std::string::String::from(#l)))
        }
        Fields::Unnamed(_) => Some(quote!(::std::string::String::from("{ any }"))),
    })
}

fn enum_type(e: &syn::DataEnum, c: &SerdeAttrs) -> syn::Result<TokenStream2> {
    let case = c.rename_all.unwrap_or(Case::None);
    let mut alts = Vec::new();
    for v in &e.variants {
        let va = serde_attrs(&v.attrs)?;
        if va.skip {
            continue;
        }
        let name = va
            .rename
            .clone()
            .unwrap_or_else(|| apply_case(&v.ident.to_string(), case));
        let lit = format!("\"{name}\"");
        let payload = variant_payload(v, &va)?;
        let alt = match (&c.tag, &c.content, c.untagged) {
            (_, _, true) => payload.unwrap_or_else(|| quote!(::std::string::String::from("nil"))),
            (Some(tag), Some(content), false) => {
                let head = format!("{}: {lit}", key_of(tag));
                match payload {
                    None => quote!(format!("{{ {} }}", #head)),
                    Some(p) => {
                        let ck = key_of(content);
                        quote!(format!("{{ {}, {}: {} }}", #head, #ck, #p))
                    }
                }
            }
            (Some(tag), None, false) => {
                let head = format!("{}: {lit}", key_of(tag));
                match &v.fields {
                    Fields::Named(f) => {
                        table_type(f, va.rename_all.unwrap_or(Case::None), false, &[head])?
                    }
                    Fields::Unit => quote!(format!("{{ {} }}", #head)),
                    Fields::Unnamed(f) if f.unnamed.len() == 1 => {
                        let l = luau_of(&f.unnamed[0].ty);
                        quote!(format!("{{ {} }} & {}", #head, #l))
                    }
                    Fields::Unnamed(f) => {
                        return Err(Error::new(
                            f.span(),
                            "serde cannot internally tag a tuple variant",
                        ));
                    }
                }
            }
            (None, _, false) => match payload {
                None => quote!(::std::string::String::from(#lit)),
                Some(p) => {
                    let k = key_of(&name);
                    quote!(format!("{{ {}: {} }}", #k, #p))
                }
            },
        };
        alts.push(alt);
    }
    Ok(quote! {{
        // Luau forbids mixing `|` and `&` without parentheses.
        let alts: ::std::vec::Vec<::std::string::String> = ::std::vec![#(#alts),*]
            .into_iter()
            .map(|a: ::std::string::String| if a.contains(" & ") { format!("({a})") } else { a })
            .collect();
        ::std::borrow::Cow::Owned(if alts.is_empty() { ::std::string::String::from("never") } else { alts.join(" | ") })
    }})
}

/// Gives a type its Luau type, following its serde attributes.
#[proc_macro_derive(LuauType, attributes(serde))]
pub fn derive_luau_type(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as DeriveInput);
    match expand_derive(&input) {
        Ok(t) => t.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_derive(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let name = &input.ident;
    let c = serde_attrs(&input.attrs)?;
    let mut generics = input.generics.clone();
    for tp in generics.type_params_mut() {
        tp.bounds.push(syn::parse_quote!(::vett_engine::LuauType));
    }
    let (ig, tg, wc) = generics.split_for_impl();

    let body = if let Some(proxy) = &c.proxy {
        luau_of(proxy)
    } else {
        match &input.data {
            Data::Struct(s) => match &s.fields {
                Fields::Named(f) if c.transparent => {
                    let field = f
                        .named
                        .iter()
                        .find(|f| !serde_attrs(&f.attrs).is_ok_and(|a| a.skip));
                    let ty = &field
                        .ok_or_else(|| Error::new(f.span(), "transparent struct without a field"))?
                        .ty;
                    luau_of(ty)
                }
                Fields::Named(f) => {
                    let t =
                        table_type(f, c.rename_all.unwrap_or(Case::None), c.may_be_absent, &[])?;
                    quote!(::std::borrow::Cow::Owned(#t))
                }
                Fields::Unnamed(f) if f.unnamed.len() == 1 => luau_of(&f.unnamed[0].ty),
                Fields::Unnamed(_) => quote!(::std::borrow::Cow::Borrowed("{ any }")),
                Fields::Unit => quote!(::std::borrow::Cow::Borrowed("nil")),
            },
            Data::Enum(e) => enum_type(e, &c)?,
            Data::Union(u) => {
                return Err(Error::new(
                    u.union_token.span(),
                    "LuauType does not support unions",
                ));
            }
        }
    };

    Ok(quote! {
        impl #ig ::vett_engine::LuauType for #name #tg #wc {
            fn luau_type() -> ::std::borrow::Cow<'static, str> { #body }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_conversion() {
        assert_eq!(
            apply_case("ChangesRequested", Case::Snake),
            "changes_requested"
        );
        assert_eq!(apply_case("base_view", Case::Camel), "baseView");
        assert_eq!(apply_case("base_view", Case::Kebab), "base-view");
        assert_eq!(apply_case("Open", Case::ScreamingSnake), "OPEN");
        assert_eq!(apply_case("Open", Case::None), "Open");
        assert_eq!(apply_case("pr_url", Case::Lower), "prurl");
    }

    #[test]
    fn segments() {
        assert!(valid_segment("pr"));
        assert!(valid_segment("a1_b"));
        assert!(!valid_segment("1a"));
        assert!(!valid_segment("A"));
        assert!(!valid_segment(""));
    }
}
