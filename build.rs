fn main() {
    println!("cargo:rerun-if-changed=kadr.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("kadr.ico");
    res.set("FileDescription", "Kadr");
    res.set("ProductName", "Kadr");
    res.compile().expect("не удалось встроить иконку");
}
