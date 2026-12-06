//! The shim that `proctree` starts for each tree, when the supervising program
//! doesn't serve as one itself (see `proctree::run_shim_if_requested`).

fn main() {
    proctree::run_shim_if_requested();
    eprintln!("proctree-shim is started by proctree, not by hand");
    std::process::exit(2);
}
