#![allow(dead_code)]
use regol::{Feature, FeatureId, Geometry, Library, source::Source};
use regol_overpass::{
    Counts, FeatureStatus, GroupData, OutputGroup, OutputSink, Request, execute_groups,
    execute_stream_parallel,
};
use std::{
    ops::ControlFlow,
    sync::{
        LazyLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

pub const GEOGRAPHY_BYTES: &[u8] = include_bytes!("../../overpass/tests/fixtures/geography.gol");
pub const MONACO_BYTES: &[u8] =
    include_bytes!("../../overpass/tests/fixtures/monaco-2026-01-01.gol");
pub const MONACO_WINDOW: [f64; 4] = [7.407, 43.72, 7.44, 43.75];

pub static GEOGRAPHY: LazyLock<Library<&'static [u8]>> =
    LazyLock::new(|| Library::new(GEOGRAPHY_BYTES).expect("valid geography fixture"));
pub static MONACO: LazyLock<Library<&'static [u8]>> =
    LazyLock::new(|| Library::new(MONACO_BYTES).expect("valid monaco fixture"));
pub static POOL: LazyLock<rayon::ThreadPool> = LazyLock::new(|| {
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .expect("fuzz thread pool")
});

pub const STEP_LIMIT_ERR: &str = "__fuzz_step_limit__";

#[derive(Debug, PartialEq, Eq)]
pub enum CollectedGroup {
    Features(Vec<FeatureId>),
    Count {
        nodes: usize,
        ways: usize,
        relations: usize,
        areas: Option<usize>,
    },
}

struct IdSink(Vec<CollectedGroup>);

impl<'a, S: Source> OutputSink<'a, S> for IdSink {
    type Prepared = ();
    type Preparation = ();

    fn group(
        &mut self,
        _group: OutputGroup<'_>,
        counts: Option<Counts>,
    ) -> Result<ControlFlow<()>, String> {
        let entry = match counts {
            Some(c) => CollectedGroup::Count {
                nodes: c.nodes,
                ways: c.ways,
                relations: c.relations,
                areas: c.areas,
            },
            None => CollectedGroup::Features(Vec::new()),
        };
        self.0.push(entry);
        Ok(ControlFlow::Continue(()))
    }

    fn feature(
        &mut self,
        group: OutputGroup<'_>,
        feature: Feature<'a, S>,
        _: Option<Geometry>,
        _: Option<()>,
    ) -> Result<FeatureStatus, String> {
        let CollectedGroup::Features(ids) = &mut self.0[group.index] else {
            unreachable!()
        };
        ids.push(feature.id());
        Ok(FeatureStatus::Accepted)
    }
}

pub fn check_budget(limit: usize) -> impl Fn() -> Result<(), String> + Sync {
    let steps = AtomicUsize::new(0);
    let start = Instant::now();
    move || {
        let n = steps.fetch_add(1, Ordering::Relaxed);
        if n >= limit || (n & 3 == 0 && start.elapsed() >= Duration::from_millis(1500)) {
            Err(STEP_LIMIT_ERR.into())
        } else {
            Ok(())
        }
    }
}

pub fn collect_serial(
    lib: &Library<&'static [u8]>,
    request: Request,
    limit: usize,
) -> Result<Vec<CollectedGroup>, String> {
    let check = check_budget(limit);
    let groups = execute_groups(lib, request, &check)?;
    Ok(groups
        .into_iter()
        .map(|g| match g.data {
            GroupData::Features(fs) => {
                CollectedGroup::Features(fs.into_iter().map(|f| f.id()).collect())
            }
            GroupData::Count(c) => CollectedGroup::Count {
                nodes: c.nodes,
                ways: c.ways,
                relations: c.relations,
                areas: c.areas,
            },
        })
        .collect())
}

pub fn collect_parallel(
    lib: &Library<&'static [u8]>,
    request: Request,
    limit: usize,
) -> Result<Vec<CollectedGroup>, String> {
    let check = check_budget(limit);
    let mut sink = IdSink(Vec::new());
    execute_stream_parallel(lib, request, &mut sink, &check, &POOL, &|_| {})?;
    Ok(sink.0)
}

pub fn is_step_limit(err: &str) -> bool {
    err.contains(STEP_LIMIT_ERR)
}
