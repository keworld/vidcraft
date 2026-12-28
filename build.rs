#[cfg(windows)]
fn main() {
    // Embed the app icon into the Windows executable so Explorer/shortcuts/taskbar
    // show VidCraft's icon instead of the generic application icon.
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icons/vidcraft.ico");
    if let Err(err) = res.compile() {
        eprintln!("vidcraft: failed to embed Windows icon resource: {err}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {}
