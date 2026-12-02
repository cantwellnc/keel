//! `keel`: up | server | runner | run | validate | explain | debug | doctor
#![forbid(unsafe_code)]

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    match cmd.as_str() {
        "up" | "server" | "runner" | "run" | "validate" | "explain" | "debug" | "doctor" => {
            eprintln!("keel {cmd}: not implemented yet (see docs/DESIGN.md §7)");
            std::process::exit(2);
        }
        _ => println!("usage: keel <up|server|runner|run|validate|explain|debug|doctor>"),
    }
}
