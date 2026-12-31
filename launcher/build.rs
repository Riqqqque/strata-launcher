fn main() {
    slint_build::compile("ui/app.slint").expect("the interface didn't compile");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("../assets/logo/strata.ico")
        .set("ProductName", "Strata")
        .set("FileDescription", "Strata")
        .compile()
        .expect("the icon couldn't be added");
}
