fn main() {
    println!("cargo:rerun-if-changed=../finkas-app/ui");
    println!("cargo:rerun-if-changed=../finkas-app/assets");
    slint_build::compile("../finkas-app/ui/app.slint").expect("failed to compile Slint UI");
}
