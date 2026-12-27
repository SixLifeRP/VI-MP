// Windows companion for the sandboxed CEF bootstrap. The launcher remains a separate executable.
#![cfg(windows)]

mod goodbye;
mod launcher_page;
mod nui;
mod nui_surface;
mod pipe_line;

/// # Safety
/// The caller must supply the versioned table from the installed CEF bootstrap, after initializing CEF.
/// The table and its functions must remain available until this call returns on the bootstrap's main thread.
#[no_mangle]
pub(crate) unsafe extern "C" fn vimp_nui_backend_run(api: *const nui::cef::ApiV1) -> i32 {
    match std::panic::catch_unwind(|| {
        let api = unsafe { nui::cef::Api::from_ptr(api) }.map_err(str::to_owned)?;
        let mut args = std::env::args_os().skip(1);
        match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
            Some("nui") => {}
            Some("launcher") => return launcher_page::run(api),
            _ => return Err("expected nui helper arguments".into()),
        }
        let args: Vec<String> = args.map(|arg| arg.into_string().map_err(|_| "non-Unicode NUI argument")).collect::<Result<_, _>>()?;
        nui::run_with_backend(&args, Some(api))
    }) {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => {
            eprintln!("vimp nui: {error}");
            1
        }
        Err(_) => 1,
    }
}
