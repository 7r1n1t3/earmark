fn main() {
    // `sqlx::migrate!` embeds this directory; rebuild when a file is added.
    println!("cargo::rerun-if-changed=migrations");
    // So does `rust_i18n::i18n!` with this one.
    println!("cargo::rerun-if-changed=locales");
}
