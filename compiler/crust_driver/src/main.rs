//! The `crust` command.

fn main() {
    let exit_code = crust_syntax::with_deep_stack(|| crust_driver::run(std::env::args_os().skip(1)));
    std::process::exit(exit_code);
}
