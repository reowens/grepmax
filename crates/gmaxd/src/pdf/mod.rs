//! Explicit synthetic extraction only. No path, stdin, daemon, registry or
//! store is consulted. Real documents need separate owner authorization.
#[cfg(any(target_os = "linux", test))]
mod fixture;
#[cfg(any(target_os = "linux", test))]
mod layout;
#[cfg(target_os = "linux")]
mod poppler;

const USAGE: &str = "Usage: gmax pdf demo [--json]
Extract the built-in synthetic report on Linux. No user files or indexing.";

pub fn run(args: &[String]) -> i32 {
    let json = match args {
        [] => { println!("{USAGE}"); return 0 }
        [arg] if matches!(arg.as_str(), "-h" | "--help") => { println!("{USAGE}"); return 0 }
        [cmd] if cmd == "demo" => false,
        [cmd, flag] if cmd == "demo" && flag == "--json" => true,
        _ => { eprintln!("{USAGE}"); return 2 }
    };
    #[cfg(not(target_os = "linux"))]
    {
        let _ = json;
        eprintln!("PDF extraction requires Linux.");
        1
    }
    #[cfg(target_os = "linux")]
    {
        let report = match poppler::extract(&fixture::report(), || false) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("gmax pdf: {error}");
                return 1;
            }
        };
        if json {
            println!("{}", serde_json::to_string(&report).expect("finite PDF coordinates"));
        } else {
            println!("Synthetic report · {} pages · no index written", report.pages.len());
            for page in report.pages {
                println!("\nPage {} · {}", page.page, page.method);
                if !page.text.is_empty() { println!("{}", page.text); }
            }
        }
        0
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_file_or_store_selection_in_the_demo() {
        for args in [["demo", "/some/file.pdf"], ["demo", "-"], ["index", "--root"], ["demo", "--store"]] {
            assert_eq!(super::run(&args.map(String::from)), 2);
        }
    }
}
