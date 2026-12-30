use crate::eval::{unit::unit_tests, BenchmarkSpec};

pub fn spec() -> BenchmarkSpec {
    BenchmarkSpec::from_tasks_auto(file!(), |lang, _, _| vec![unit_tests(file!(), lang)])
}
