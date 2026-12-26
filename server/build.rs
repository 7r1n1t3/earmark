fn main() {
    // `sqlx::migrate!` embeds this directory; rebuild when a file is added.
    println!("cargo::rerun-if-changed=migrations");
}
