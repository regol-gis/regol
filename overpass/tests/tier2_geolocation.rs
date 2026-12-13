use regol::{Library, Query};
use regol_overpass::{GroupData, Request, compile_request, execute_groups};
use serde_json::{Value, json};
use std::collections::HashSet;

const MONACO: &[u8] = include_bytes!("fixtures/monaco-2026-01-01.gol");
const WINDOW: [f64; 4] = [7.407, 43.72, 7.44, 43.75];

fn ids_from_plan(lib: &Library<&[u8]>, plan: Value) -> Result<HashSet<regol::FeatureId>, String> {
    let request: Request = serde_json::from_value(plan).map_err(|e| e.to_string())?;
    let mut groups = execute_groups(lib, request, &|| Ok(()))?;
    assert_eq!(groups.len(), 1);
    let GroupData::Features(features) = groups.remove(0).data else {
        panic!("expected features");
    };
    Ok(features.into_iter().map(|f| f.id()).collect())
}

fn ids_from_ql(lib: &Library<&[u8]>, ql: &str) -> Result<HashSet<regol::FeatureId>, String> {
    let request = compile_request(ql, Some(&[WINDOW]))?;
    let mut groups = execute_groups(lib, request, &|| Ok(()))?;
    assert_eq!(groups.len(), 1);
    let GroupData::Features(features) = groups.remove(0).data else {
        panic!("expected features");
    };
    Ok(features.into_iter().map(|f| f.id()).collect())
}

#[test]
fn goql_or_keys_and_case_insensitive_substring_match_equivalently() {
    let lib = Library::new(MONACO).unwrap();
    let count = |goql: &str| -> usize {
        Query::parse(goql)
            .unwrap()
            .prepare(&lib)
            .unwrap()
            .in_bounds(regol::Bounds::WORLD)
            .count()
    };

    // Case-insensitive substring `~=` matches regex `(?i).*monaco.*`
    let c_ci = count(r#"na[name~="monaco"]"#);
    let c_re = count(r#"na[name~"(?i).*monaco.*"]"#);
    assert!(c_ci > 0);
    assert_eq!(c_ci, c_re);

    // Multi-key OR `[name|brand|operator~="monaco"]` matches manual union
    assert_eq!(
        count(r#"na[amenity][name|brand|operator~="monaco"]"#),
        count(
            r#"na[amenity][name~"(?i).*monaco.*"],na[amenity][brand~"(?i).*monaco.*"],na[amenity][operator~"(?i).*monaco.*"]"#,
        )
    );

    // Comma-separated case-insensitive list
    assert_eq!(
        count(r#"na[amenity][name~="cafe","café"]"#),
        count(r#"na[amenity][name~"(?i).*(?:cafe|café).*"]"#)
    );

    // Negated `!~=` is exact complement of `~=` on amenities
    let all_am = count("na[amenity]");
    let with_m = count(r#"na[amenity][name~="monaco"]"#);
    let without_m = count(r#"na[amenity][name!~="monaco"]"#);
    assert_eq!(with_m + without_m, all_am);
}

#[test]
fn multi_around_on_one_overpass_selector_matches_chained_sets() {
    let lib = Library::new(MONACO).unwrap();

    let chained = ids_from_ql(
        &lib,
        r#"
        node[highway=bus_stop]({{bbox}})->.stops;
        node[amenity=bench]({{bbox}})->.benches;
        nwr[amenity=cafe]({{bbox}})(around.stops:150)->.near_stop;
        nwr.near_stop(around.benches:100);
        out;
        "#,
    )
    .unwrap();
    let combined = ids_from_ql(
        &lib,
        r#"
        node[highway=bus_stop]({{bbox}})->.stops;
        node[amenity=bench]({{bbox}})->.benches;
        nwr[amenity=cafe]({{bbox}})(around.stops:150)(around.benches:100);
        out;
        "#,
    )
    .unwrap();
    assert!(!combined.is_empty());
    assert_eq!(combined, chained);
}

#[test]
fn bearing_cone_and_clear_cone_partition_directions_cleanly() {
    let lib = Library::new(MONACO).unwrap();

    // Every cafe within 200m of a bus stop either has a stop in [0..180] (east) or [180..360] (west)
    let any_dir = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "stops", "meters": 200.0}
                ]}
            ]
        }),
    )
    .unwrap();
    let east = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "stops", "meters": 200.0, "bearing": [0.0, 180.0]}
                ]}
            ]
        }),
    )
    .unwrap();
    let west = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "stops", "meters": 200.0, "bearing": [180.0, 360.0]}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(!east.is_empty() && !west.is_empty());
    let union: HashSet<_> = east.union(&west).copied().collect();
    assert_eq!(union, any_dir);

    // Wrap-around across North (315..45) works in Overpass (around..., bearing:315..45)
    let north_ql = ids_from_ql(
        &lib,
        r#"
        node[highway=bus_stop]({{bbox}})->.stops;
        node[amenity=cafe]({{bbox}})(around.stops:200, bearing:315..45);
        out;
        "#,
    )
    .unwrap();
    assert!(!north_ql.is_empty());
    assert!(north_ql.is_subset(&any_dir));

    // clear_cone is exact complement of having a point inside the cone!
    let clear_east = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "clear_cone", "reference": "stops", "meters": 200.0, "bearing": [0.0, 180.0]}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(clear_east.is_disjoint(&east));
    let all_cafes = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [{"name": "c", "source": "n[amenity=cafe]", "filters": []}]
        }),
    )
    .unwrap();
    assert_eq!(clear_east.len() + east.len(), all_cafes.len());
}

#[test]
fn relative_bearing_and_side_of_way_split_chirality() {
    let lib = Library::new(MONACO).unwrap();

    // 3-point chirality: relative bearing [0..180] (right) vs [180..360] (left) are disjoint
    let right_hand = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"anchor": "stops", "target": "benches", "bearing": [1.0, 179.0]}
                ]}
            ]
        }),
    )
    .unwrap();
    let left_hand = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"anchor": "stops", "target": "benches", "bearing": [181.0, 359.0]}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(!right_hand.is_empty() && !left_hand.is_empty());
    assert!(right_hand.is_disjoint(&left_hand));

    // Side-of-way: to_right_of vs to_left_of directed oneway roads are disjoint
    let right_of_road = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "roads", "source": "w[highway][oneway=yes]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "to_right_of", "reference": "roads", "meters": 30.0}
                ]}
            ]
        }),
    )
    .unwrap();
    let left_of_road = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "roads", "source": "w[highway][oneway=yes]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "to_left_of", "reference": "roads", "meters": 30.0}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(!right_of_road.is_empty() && !left_of_road.is_empty());
    assert!(right_of_road.is_disjoint(&left_of_road));
}

#[test]
fn within_bounds_derives_and_clips_to_catchment_box() {
    let lib = Library::new(MONACO).unwrap();

    let all_cafes = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [{"name": "c", "source": "n[amenity=cafe]", "filters": []}]
        }),
    )
    .unwrap();
    let in_tight = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "anchor", "source": "na[tourism=museum]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_bounds", "reference": "anchor", "meters": 50.0}
                ]}
            ]
        }),
    )
    .unwrap();
    let in_wide = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "anchor", "source": "na[tourism=museum]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_bounds", "reference": "anchor", "meters": 2000.0}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(!in_tight.is_empty());
    assert!(in_tight.is_subset(&in_wide));
    assert_eq!(in_wide, all_cafes);
}

#[test]
fn tier2_edge_cases_and_regression_guards() {
    let lib = Library::new(MONACO).unwrap();

    // within_bounds with $geometry must return an error, not panic.
    let geom_err = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "geometry": {"type": "Point", "coordinates": [7.42, 43.73]},
            "sets": [
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_bounds", "reference": "geometry", "meters": 50.0}
                ]}
            ]
        }),
    );
    assert!(geom_err.is_err());

    // Disjoint within_bounds filters return empty cleanly.
    let disjoint_actual = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "sw", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "geometry", "meters": 100.0}
                ]},
                {"name": "far_east", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "geometry", "minMeters": 1200.0, "meters": 3000.0}
                ]},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_bounds", "reference": "sw", "meters": 0.0},
                    {"predicate": "within_bounds", "reference": "far_east", "meters": 0.0}
                ]}
            ],
            "geometry": {"type": "Point", "coordinates": [7.412, 43.726]}
        }),
    )
    .unwrap();
    assert!(disjoint_actual.is_empty());

    // bearing: [0.0, 360.0] matches all directions identically to no bearing filter.
    let no_bearing = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "stops", "meters": 200.0}
                ]}
            ]
        }),
    )
    .unwrap();
    let full_circle = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "stops", "meters": 200.0, "bearing": [0.0, 360.0]}
                ]}
            ]
        }),
    )
    .unwrap();
    assert_eq!(full_circle, no_bearing);

    let clear_full = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"predicate": "clear_cone", "reference": "stops", "meters": 200.0, "bearing": [0.0, 360.0]}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(clear_full.is_disjoint(&no_bearing));

    // RelativeBearing with maxDistance narrows matches to nearby anchor/target pairs.
    let rel_unbounded = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"anchor": "stops", "target": "benches", "bearing": [1.0, 179.0]}
                ]}
            ]
        }),
    )
    .unwrap();
    let rel_bounded = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["c"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "c", "source": "n[amenity=cafe]", "filters": [
                    {"anchor": "stops", "target": "benches", "bearing": [1.0, 179.0], "maxDistance": 100.0}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(rel_bounded.is_subset(&rel_unbounded));
    assert!(rel_bounded.len() < rel_unbounded.len());

    // GOQL OR-key expansion enforces the 1,024-predicate budget across expanded selectors.
    // 2^8 = 256 selectors x 8 predicates = 2,048 predicates > 1,024.
    let err = Query::parse("n[a|b][c|d][e|f][g|h][i|j][k|l][m|n][o|p]").unwrap_err();
    assert!(err.to_string().contains("1024 predicates"), "err={err}");

    // Overpass (if:...) with geometry metrics skips unusable geometries rather than aborting.
    let all_nwr_metric = ids_from_ql(&lib, "nwr({{bbox}})(if:length() >= 0); out;").unwrap();
    assert!(!all_nwr_metric.is_empty());
}
