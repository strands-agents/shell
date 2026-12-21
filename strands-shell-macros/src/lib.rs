use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemFn, LitStr, parse_macro_input};

/// Register an async function as a shell command.
///
/// The command name can be any string, such as `"my-tool"`. The function
/// takes the kernel and the arguments after the command name, and returns a
/// `strands_shell::commands::CommandResult`. The command is registered for
/// every `Shell` in the process.
///
/// Usage:
/// ```ignore
/// use strands_shell::prelude::*;
///
/// #[command("my-tool")]
/// async fn cmd_my_tool(os: &dyn Kernel, args: &[String]) -> CommandResult {
///     let mut out = io::stdout()?;
///     wprintln!(out, "{}", args.join(" "))?;
///     Ok(0)
/// }
/// ```
#[proc_macro_attribute]
pub fn command(attr: TokenStream, item: TokenStream) -> TokenStream {
    let name = parse_macro_input!(attr as LitStr);
    let mut func = parse_macro_input!(item as ItemFn);
    let func_ident = &func.sig.ident;

    // A command name can hold characters an identifier cannot, such as `-`.
    let suffix: String = name
        .value()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    let registration_ident =
        syn::Ident::new(&format!("__STRANDS_SHELL_CMD_{suffix}"), func_ident.span());

    // Make the function pub(crate) so the WASM static lookup table in
    // commands/mod.rs can reference it directly.
    func.vis = syn::Visibility::Restricted(syn::VisRestricted {
        pub_token: syn::token::Pub::default(),
        paren_token: syn::token::Paren::default(),
        in_token: None,
        path: Box::new(syn::parse_quote!(crate)),
    });

    // Absolute paths, so the expansion resolves the same way inside
    // strands-shell and in crates that depend on it.
    let expanded = quote! {
        #func

        #[cfg(not(target_arch = "wasm32"))]
        ::strands_shell::__private::inventory::submit! {
            ::strands_shell::commands::CommandEntry {
                name: #name,
                func: |os, args| Box::pin(#func_ident(os, args)),
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        #[used]
        static #registration_ident: () = ();
    };

    expanded.into()
}
