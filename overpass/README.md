# regol-overpass

Compile and execute bounded Overpass QL queries against a `regol::Library`. A query can select features by tag, box, polygon, named area, proximity or direct membership. It can combine sets, filter candidates, loop over node neighbourhoods and emit multiple outputs. The library works with local and range-backed GOL sources, including browser WebAssembly.

```rust
use regol::Library;
use regol::source::Source;
use regol_overpass::{compile_request, execute_groups, GroupData};

fn cafes<S: Source>(library: &Library<S>) -> Result<Vec<String>, String> {
    let request = compile_request(
        "node[amenity=cafe](43.733,7.414,43.742,7.426); out body asc;",
        None,
    )?;
    let mut ids = Vec::new();
    for group in execute_groups(library, request, &|| Ok(()))? {
        if let GroupData::Features(features) = group.data {
            ids.extend(features.iter().map(|feature| feature.id().to_string()));
        }
    }
    Ok(ids)
}
```

Each output group carries its name, mode, detail, sort order and optional limit. The `explicit_mode` flag distinguishes `out body geom` from `out body`. Feature groups contain handles borrowed from the open library, so consumers can read just the IDs, tags or geometries they need. An explicit `out count` returns counts by OSM type. Intermediate set and geometry traversal limits apply during evaluation.

Use `out ids 5` for the first five IDs in type and ID order or `out center tags qt 5` for the first five results in quadtile order. The limit applies to that output only. Later statements can still use the full set.

Use `execute_stream` with an `OutputSink` to consume results incrementally. The sink can stop after a group or a feature. On native targets, `execute_stream_parallel` can prepare features on a caller-supplied Rayon pool and deliver them in query order.

Pass west/south/east/north windows to `compile_request` when the query contains `{{bbox}}`. An explicit box or named-area lookup can run without a viewport. `compiler::compile` returns the serialized query plan. Native clients can populate a request's named lookups with `area_index::AreaIndex::hydrate` and generate a matching index with `area_index::build`.

Regol Live uses this compiler and executor for its **Overpass QL** mode. Select it in the hosted map and run `node[amenity=cafe]({{bbox}}); out count;` to count café nodes in the current view. The CLI runs the same query with `regol overpass`. [Open Regol Live](https://live.regol.org/) · [Command-line examples](https://github.com/regol-gis/regol/tree/main/cli#overpass-ql)

Use `(id:…)` to narrow a bounded selection to one or more OSM IDs. For example, `relation(id:2207095)[route]({{bbox}}); out body;` looks for a particular route in the current view. An ID list alone does not bound a query.

Structured plan clients can add `{"selector":"*[name]"}` to a set’s `filters` to test a GOQL selector on each incoming feature. These filters run in pipeline order and can refine a stored set without a second index scan. All selectors are parsed before execution, including unused declarations.

Set `"setStats":true` on a request to collect `ExecutionStats::sets` for the steps actually executed. Each entry identifies the original set index, candidate iterator reads, matches kept for output or reuse, and handles retained for later steps. Overlapping output-only matches already emitted by an earlier set can be skipped. A sink that stops early receives counts for the work performed so far.
