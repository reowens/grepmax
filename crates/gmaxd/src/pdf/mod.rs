//! PDF text for the index (`index`, for a project that opts in with
//! `!*.pdf`), the tools it needs (`tool_lines`, for `gmax doctor`), and
//! `gmax pdf demo`, which extracts a built-in synthetic report.
#[cfg(any(target_os = "linux", test))]
mod fixture;
pub mod index;
#[cfg(any(target_os = "linux", test))]
mod layout;
#[cfg(target_os = "linux")]
mod poppler;

/// The demo's synthetic report, for tests outside this module.
#[cfg(all(test, target_os = "linux"))]
pub fn synthetic_report() -> Vec<u8> {
    fixture::report()
}

/// Why a PDF cannot be indexed off Linux.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub const UNSUPPORTED_PLATFORM: &str =
    "PDF indexing needs Linux (Poppler, Tesseract and Bubblewrap); this file is not indexed here.";

/// What `gmax doctor` reports for a project that opts in to PDFs: `Ok` with
/// each tool that is ready, `Err` with one line for each problem.
pub fn tool_lines() -> Vec<Result<String, String>> {
    #[cfg(target_os = "linux")]
    {
        use poppler::{OCR_TOOLS, TEXT_TOOLS, tool_problem};
        let mut out = Vec::new();
        for tool in TEXT_TOOLS.iter().chain(OCR_TOOLS.iter()) {
            out.push(match tool_problem(tool) {
                Some(problem) => Err(problem),
                None => Ok(format!("PDF tool {}: {}", tool.name, tool.path)),
            });
        }
        out.push(match poppler::tessdata() {
            Some(dir) => Ok(format!("PDF OCR language data: {dir}/eng.traineddata")),
            None => Err(poppler::ENG_MISSING.into()),
        });
        if poppler::tool_problem(&poppler::BWRAP).is_none() && poppler::tool_problem(&poppler::INFO).is_none() {
            out.push(match poppler::sandbox_problem() {
                Some(problem) => Err(problem),
                None => Ok("PDF sandbox: bwrap starts isolated helpers".into()),
            });
        }
        out
    }
    #[cfg(not(target_os = "linux"))]
    {
        vec![Err(UNSUPPORTED_PLATFORM.into())]
    }
}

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
