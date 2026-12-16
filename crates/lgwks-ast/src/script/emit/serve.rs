//! The `serve` word: the tenant HTTP edge as one flow step.

use super::super::Result;
use super::super::{RouteMethod, Serve};
use super::{body, bound, code, runtime, site_of};
use proc_macro2::TokenStream;
use quote::quote;

/// `serve on port ..., at most N runs in flight:` and its `route`s.
///
/// Each route becomes a [`TypedRoute`](::lgwks_runtime::rt::serve::TypedRoute)
/// whose closure decodes its typed body through `lgwks_std::json` (a failure
/// is `400` naming the field) and runs its block; the serve answers `503`
/// past its ceiling and drains on stop.
pub(super) fn serve(declared: &Serve) -> Result<TokenStream> {
    let script = runtime();
    let site = site_of(declared.site());
    let label = declared.label();
    let max = bound(declared.bound());
    // The options answer `ServeError`; the flow answers `FlowError`, so the
    // refusal is carried across by name rather than by a `?` with no `From`.
    let refused = quote! {
        .map_err(|cause| #script::FlowError::failed(
            ::std::format!("the serve options are refused: {cause}")
        ))?
    };
    let options = match *declared.port() {
        super::super::ServePort::Env(ref name) => {
            quote!(#script::ServeOptions::from_env_ephemeral(#name, #max) #refused)
        }
        super::super::ServePort::Expr(ref port_code) => {
            let port = code(port_code)?;
            quote!(#script::ServeOptions::new_ephemeral(#port, #max) #refused)
        }
    };
    let mut routes = TokenStream::new();
    for route in declared.routes() {
        routes.extend(route_tokens(route)?);
    }
    Ok(quote! {
        #script::serve_at(scope, #label, #site, #options, ::std::vec![#routes]).await
    })
}

/// One route as a `TypedRoute` with its typed closure.
fn route_tokens(route: &super::super::Route) -> Result<TokenStream> {
    let script = runtime();
    let method = match route.method() {
        RouteMethod::Get => quote!(::lgwks_runtime::rt::serve::RouteMethod::Get),
        RouteMethod::Post => quote!(::lgwks_runtime::rt::serve::RouteMethod::Post),
    };
    let path = route.path();
    let body_ty = code(route.body_ty())?;
    let output_ty = code(route.output_ty())?;
    let site = site_of(route.site());
    let label = route.label();
    let inner = body(route.body())?.into_ok_statements();
    Ok(quote! {
        ::lgwks_runtime::rt::serve::TypedRoute::new(#method, #path, {
            let site = #site;
            let label = #label;
            move |tenant: ::std::string::String, body_bytes: ::std::vec::Vec<u8>| {
                let site = site;
                let label: &'static str = label;
                ::std::boxed::Box::pin(async move {
                    let raw: &[u8] = if body_bytes.is_empty() { b"null" } else { &body_bytes };
                    let decoded: #body_ty = match ::lgwks_std::json::from_slice(raw) {
                        ::core::result::Result::Ok(value) => value,
                        ::core::result::Result::Err(error) => {
                            let message = ::std::format!(
                                "the body does not decode as this route's input: {error}"
                            );
                            return ::core::result::Result::Err((400u16, message));
                        }
                    };
                    let outcome: ::core::result::Result<#output_ty, #script::FlowError> = async {
                        let scope = &#script::Scope::root(#script::Tenant::new(&tenant).map_err(|error| {
                            #script::FlowError::failed(::std::format!("the tenant is refused: {error}"))
                        })?);
                        let scope = &scope.enter_at(label, site)?;
                        // A route body may use neither binding; a named borrow keeps
                        // both live without an unused-variable warning in the caller.
                        let _entered: &#script::Scope = scope;
                        let body = decoded;
                        let _input: &_ = &body;
                        #inner
                    }.await;
                    match outcome {
                        ::core::result::Result::Ok(value) => {
                            match ::lgwks_std::json::to_vec(&value) {
                                ::core::result::Result::Ok(bytes) => ::core::result::Result::Ok(bytes),
                                ::core::result::Result::Err(error) => {
                                    ::core::result::Result::Err((500u16, ::std::format!("the route output could not be encoded: {error}")))
                                }
                            }
                        }
                        ::core::result::Result::Err(error) => {
                            ::core::result::Result::Err((500u16, ::std::format!("the route handler failed: {error}")))
                        }
                    }
                })
            }
        }),
    })
}
