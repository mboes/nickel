//! Differential testing of parser implementations over a corpus of real Nickel code.
//!
//! The recursive descent parser (the *candidate*) is meant to be a drop-in replacement for the
//! LALRPOP-generated parser (the *reference*). These tests parse every input of the corpus (see
//! [corpus]) with both and require:
//!
//! - when the reference parses an input without errors, the candidate parses it without errors
//!   into exactly the same value, positions included;
//! - when the reference reports errors, the candidate reports at least one error as well. Error
//!   values and recovered ASTs are not compared: improving them is an explicit goal of the
//!   rewrite.
//!
//! The candidate's ASTs must also uphold the span invariants of [common::spans].
//!
//! The `mutations` test does the same on mutants of the small inputs of the corpus (see [mutate]),
//! which are mostly invalid.
//!
//! Set `NICKEL_DIFFERENTIAL_FILTER=<substring>` to only run the cases whose name contains the
//! given substring. Set `NICKEL_DIFFERENTIAL_MUTANTS=<count>` and
//! `NICKEL_DIFFERENTIAL_SEED=<seed>` to fuzz more (or differently) than the default.

#[path = "../common/mod.rs"]
mod common;
mod corpus;
mod mutate;

use common::{parsers, spans};

use std::collections::BTreeMap;

use nickel_lang_parser::{
    ast::AstAlloc,
    files::{FileId, Files},
};
use similar::TextDiff;

use common::parsers::{Entry, Outcome, ParserImpl};
use corpus::Case;

/// Maximum number of failures printed in full.
const MAX_REPORTED: usize = 10;
/// Maximum number of lines of each printed diff.
const MAX_DIFF_LINES: usize = 60;

fn filter() -> Option<String> {
    std::env::var("NICKEL_DIFFERENTIAL_FILTER").ok()
}

/// The primary corpus, filtered by `NICKEL_DIFFERENTIAL_FILTER`.
fn primary_corpus() -> Vec<Case> {
    let cases = corpus::collect();
    assert!(
        cases.len() > 500,
        "the corpus is suspiciously small ({} cases): is the repository layout as expected?",
        cases.len()
    );

    match filter() {
        Some(filter) => cases
            .into_iter()
            .filter(|case| case.name.contains(&filter))
            .collect(),
        None => cases,
    }
}

/// The primary corpus, plus cases for the secondary entry points mined from the reference ASTs.
fn full_corpus() -> Vec<Case> {
    let primary = primary_corpus();
    let mut mined = BTreeMap::new();

    for case in primary.iter().filter(|case| case.entry == Entry::Term) {
        let alloc = AstAlloc::new();
        let file_id = Files::empty().add(case.name.as_str(), case.source.clone());

        if let Some((ast, errors)) = parsers::reference().parse_term(&alloc, file_id, &case.source)
            && errors.is_empty()
        {
            for input in corpus::mine(&ast, &case.source) {
                // Keep the first case an input was mined from, to locate it.
                mined.entry(input).or_insert_with(|| case.name.clone());
            }
        }
    }

    let mut counters: BTreeMap<Entry, usize> = BTreeMap::new();
    let mined = mined.into_iter().map(|((entry, source), origin)| {
        let counter = counters.entry(entry).or_default();
        *counter += 1;

        Case {
            name: format!("{origin}~{entry:?}#{counter}"),
            entry,
            source,
        }
    });

    primary.into_iter().chain(mined).collect()
}

enum Failure {
    /// Both parsers succeeded, but the produced values differ.
    ValueMismatch { diff: String },
    /// The reference succeeded, the candidate reported errors.
    UnexpectedErrors { errors: String },
    /// The reference reported errors, the candidate didn't.
    MissingErrors { reference_errors: String },
    /// The candidate panicked.
    CandidatePanic { message: String },
}

/// Parse a case, turning a panic into an error carrying the panic message.
fn parse_catching(
    parser: &dyn ParserImpl,
    alloc: &AstAlloc,
    file_id: FileId,
    case: &Case,
) -> Result<Outcome, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        parser.parse(alloc, file_id, case.entry, &case.source)
    }))
    .map_err(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| String::from("<no message>"))
    })
}

fn compare(reference: &Outcome, candidate: &Outcome) -> Option<Failure> {
    let reference_ok = reference.errors.is_empty() && reference.value.is_some();
    let candidate_ok = candidate.errors.is_empty() && candidate.value.is_some();

    match (reference_ok, candidate_ok) {
        (true, true) => {
            let (expected, actual) = (
                reference.value.as_deref().unwrap(),
                candidate.value.as_deref().unwrap(),
            );

            (expected != actual).then(|| Failure::ValueMismatch {
                diff: windowed_diff(expected, actual),
            })
        }
        (true, false) => Some(Failure::UnexpectedErrors {
            errors: format!("{:#?}", candidate.errors),
        }),
        (false, true) => Some(Failure::MissingErrors {
            reference_errors: format!("{:#?}", reference.errors),
        }),
        (false, false) => None,
    }
}

/// Number of bytes of the compact renderings kept around the first difference.
const DIFF_WINDOW: usize = 3000;

/// Diff two different compact renderings. Rendering whole trees in a readable way is too
/// expensive for some inputs, so we only prettify and diff a window around the first difference.
fn windowed_diff(expected: &str, actual: &str) -> String {
    let first_diff = expected
        .char_indices()
        .zip(actual.chars())
        .find(|((_, e), a)| e != a)
        .map(|((idx, _), _)| idx)
        .unwrap_or(expected.len().min(actual.len()));

    let window = |rendering: &str| {
        let mut start = first_diff.saturating_sub(DIFF_WINDOW);
        while !rendering.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (first_diff + DIFF_WINDOW).min(rendering.len());
        while !rendering.is_char_boundary(end) {
            end += 1;
        }

        let elided = |b| if b { "..." } else { "" };
        let pretty = parsers::prettify(&rendering[start..end]);
        format!(
            "{}{pretty}{}",
            elided(start > 0),
            elided(end < rendering.len())
        )
    };

    let (expected, actual) = (window(expected), window(actual));

    truncate_lines(
        &TextDiff::from_lines(&expected, &actual)
            .unified_diff()
            .context_radius(6)
            .header("reference", "candidate")
            .to_string(),
        MAX_DIFF_LINES,
    )
}

fn truncate_lines(s: &str, max: usize) -> String {
    let total = s.lines().count();
    let mut out: String = s.lines().take(max).flat_map(|l| [l, "\n"]).collect();

    if total > max {
        out.push_str(&format!("... ({} more lines)\n", total - max));
    }
    out
}

/// Compare `candidate` against `reference` on `cases`. Panics with a report if they disagree.
fn run_differential(reference: &dyn ParserImpl, candidate: &dyn ParserImpl, cases: &[Case]) {
    // (entry -> (total, reference ok))
    let mut stats: BTreeMap<Entry, (usize, usize)> = BTreeMap::new();
    let mut failures = Vec::new();

    for case in cases {
        let file_id = Files::empty().add(case.name.as_str(), case.source.clone());
        let alloc_ref = AstAlloc::new();
        let alloc_cand = AstAlloc::new();

        let reference_outcome = parse_catching(reference, &alloc_ref, file_id, case);
        let candidate_outcome = parse_catching(candidate, &alloc_cand, file_id, case);

        let stat = stats.entry(case.entry).or_default();
        stat.0 += 1;
        if reference_outcome
            .as_ref()
            .is_ok_and(|outcome| outcome.errors.is_empty())
        {
            stat.1 += 1;
        }

        let failure = match (&reference_outcome, &candidate_outcome) {
            (_, Err(message)) => Some(Failure::CandidatePanic {
                message: message.clone(),
            }),
            (Ok(reference), Ok(candidate)) => compare(reference, candidate),
            // The reference has bugs too: the LALRPOP parser trips a debug assertion during error
            // recovery on some invalid inputs. We consider that it rejects the input.
            (Err(message), Ok(candidate)) => (candidate.errors.is_empty()
                && candidate.value.is_some())
            .then(|| Failure::MissingErrors {
                reference_errors: format!("the reference panicked: {message}"),
            }),
        };

        if let Some(failure) = failure {
            failures.push((case, failure));
        }
    }

    println!(
        "{} vs {}: {} cases",
        reference.name(),
        candidate.name(),
        cases.len()
    );
    for (entry, (total, ok)) in &stats {
        println!(
            "  {entry:?}: {total} cases ({ok} parsed by the reference, {} with errors)",
            total - ok
        );
    }

    if failures.is_empty() {
        return;
    }

    let mut report = format!(
        "{} of {} cases differ between {} and {}\n",
        failures.len(),
        cases.len(),
        reference.name(),
        candidate.name()
    );

    for (case, failure) in failures.iter().take(MAX_REPORTED) {
        report.push_str(&format!("\n=== {} ({:?})\n", case.name, case.entry));
        if case.entry != Entry::Term || case.source.len() < 200 {
            report.push_str(&format!("--- source:\n{}\n", case.source));
        }

        match failure {
            Failure::ValueMismatch { diff } => {
                report.push_str(&format!("--- the parsed values differ:\n{diff}"))
            }
            Failure::UnexpectedErrors { errors } => report.push_str(&format!(
                "--- the reference succeeded, but the candidate reported errors:\n{errors}\n"
            )),
            Failure::MissingErrors { reference_errors } => report.push_str(&format!(
                "--- the reference reported errors, but the candidate succeeded. Reference \
                errors:\n{reference_errors}\n"
            )),
            Failure::CandidatePanic { message } => {
                report.push_str(&format!("--- the candidate panicked:\n{message}\n"))
            }
        }
    }

    if failures.len() > MAX_REPORTED {
        report.push_str(&format!(
            "\n... and {} more. Remaining failing cases:\n",
            failures.len() - MAX_REPORTED
        ));
        for (case, _) in failures.iter().skip(MAX_REPORTED) {
            report.push_str(&format!("  {} ({:?})\n", case.name, case.entry));
        }
    }

    panic!("{report}");
}

#[test]
fn differential() {
    run_differential(parsers::reference(), parsers::candidate(), &full_corpus());
}

#[test]
fn mutations() {
    let env_number = |var: &str, default: u64| {
        std::env::var(var).map_or(default, |value| {
            value
                .parse()
                .unwrap_or_else(|_| panic!("{var} must be a number"))
        })
    };
    let count = env_number("NICKEL_DIFFERENTIAL_MUTANTS", 20_000) as usize;
    let seed = env_number("NICKEL_DIFFERENTIAL_SEED", 0x5eed);

    // We don't apply the filter before mutation, so that the names of the mutants (and the mutants
    // themselves) don't depend on it.
    let mut mutants = mutate::mutants(&corpus::collect(), count, seed);

    if let Some(filter) = filter() {
        mutants.retain(|case| case.name.contains(&filter));
    }

    run_differential(parsers::reference(), parsers::candidate(), &mutants);
}

/// Check the span invariants on the candidate's ASTs, for every input it parses without errors.
#[test]
fn span_invariants() {
    let candidate = parsers::candidate();
    let mut report = String::new();
    let mut checked = 0;

    for case in primary_corpus()
        .iter()
        .filter(|case| case.entry == Entry::Term)
    {
        let alloc = AstAlloc::new();
        let file_id = Files::empty().add(case.name.as_str(), case.source.clone());

        let Some((ast, errors)) = candidate.parse_term(&alloc, file_id, &case.source) else {
            continue;
        };
        if !errors.is_empty() {
            continue;
        }

        checked += 1;
        let ast = alloc.alloc(ast);
        let violations = spans::check(ast, &case.source);

        if !violations.is_empty() {
            report.push_str(&format!("\n=== {}\n", case.name));
            for violation in violations {
                let text = case
                    .source
                    .get(violation.span.to_range())
                    .unwrap_or("<invalid span>");
                report.push_str(&format!(
                    "  {violation}: {:?}\n",
                    truncate_lines(text, 3).trim_end()
                ));
            }
        }
    }

    println!("checked span invariants on {checked} ASTs");
    assert!(
        report.is_empty(),
        "span invariants violated by {}:\n{report}",
        candidate.name()
    );
}

/// Self-tests of the harness: a candidate that disagrees with the reference must be caught.
mod harness {
    use super::*;
    use nickel_lang_parser::{ast::Ast, error::ParseError, files::FileId};

    /// A broken parser: the reference, run on the input prefixed with a space. Spans are thus off
    /// by one, and inputs whose first token is relevant to how they parse (none here) could
    /// change meaning.
    struct Shifted;

    impl ParserImpl for Shifted {
        fn name(&self) -> &'static str {
            "shifted"
        }

        fn parse(&self, alloc: &AstAlloc, file_id: FileId, entry: Entry, source: &str) -> Outcome {
            parsers::reference().parse(alloc, file_id, entry, &format!(" {source}"))
        }

        fn parse_term<'ast>(
            &self,
            alloc: &'ast AstAlloc,
            file_id: FileId,
            source: &str,
        ) -> Option<(Ast<'ast>, Vec<ParseError>)> {
            parsers::reference().parse_term(alloc, file_id, &format!(" {source}"))
        }
    }

    /// A broken parser that accepts everything: it parses `null` whatever the input.
    struct AcceptsAll;

    impl ParserImpl for AcceptsAll {
        fn name(&self) -> &'static str {
            "accepts-all"
        }

        fn parse(
            &self,
            alloc: &AstAlloc,
            file_id: FileId,
            _entry: Entry,
            _source: &str,
        ) -> Outcome {
            parsers::reference().parse(alloc, file_id, Entry::Term, "null")
        }

        fn parse_term<'ast>(
            &self,
            alloc: &'ast AstAlloc,
            file_id: FileId,
            _source: &str,
        ) -> Option<(Ast<'ast>, Vec<ParseError>)> {
            parsers::reference().parse_term(alloc, file_id, "null")
        }
    }

    fn case(entry: Entry, source: &str) -> Case {
        Case {
            name: format!("inline:{source}"),
            entry,
            source: source.to_owned(),
        }
    }

    fn report(candidate: &dyn ParserImpl, cases: &[Case]) -> String {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_differential(parsers::reference(), candidate, cases)
        }));

        let payload = result.expect_err("the harness should have detected a difference");
        payload
            .downcast_ref::<String>()
            .cloned()
            .expect("the harness panics with a String report")
    }

    #[test]
    fn detects_span_differences() {
        let report = report(
            &Shifted,
            &[
                case(Entry::Term, "let x = 1 in x + 1"),
                case(Entry::FixedType, "forall a. a -> Array a"),
            ],
        );

        assert!(report.starts_with("2 of 2 cases differ"), "{report}");
        assert!(report.contains("the parsed values differ"), "{report}");
        assert!(report.contains("-") && report.contains("+"), "{report}");
    }

    #[test]
    fn detects_missing_errors() {
        let report = report(&AcceptsAll, &[case(Entry::Term, "let x = in")]);

        assert!(report.starts_with("1 of 1 cases differ"), "{report}");
        assert!(
            report.contains("the reference reported errors, but the candidate succeeded"),
            "{report}"
        );
    }

    #[test]
    fn rendering_is_canonical() {
        // Parse the same type several times: the iteration order of the `excluded` hash sets
        // differs between runs (each set gets a new random state), the rendering mustn't.
        let source = "forall r. {a : Number, b : String, c : Bool, d : Dyn; r} -> {_ : Number}";
        let renderings: std::collections::HashSet<_> = (0..20)
            .map(|_| {
                let alloc = AstAlloc::new();
                let file_id = Files::empty().add("test", source);
                parsers::reference()
                    .parse(&alloc, file_id, Entry::FixedType, source)
                    .value
                    .unwrap()
            })
            .collect();

        assert_eq!(renderings.len(), 1, "{renderings:#?}");
    }

    #[test]
    fn prettify_reindents() {
        assert_eq!(
            parsers::prettify(r#"Foo { a: [1, 2], b: "x, {y}", c: `i, d` (generated), e: () }"#),
            indoc::indoc! {r#"
                Foo {
                    a: [
                        1,
                        2
                    ],
                    b: "x, {y}",
                    c: `i, d` (generated),
                    e: ()
                }"#}
        );
    }
}
