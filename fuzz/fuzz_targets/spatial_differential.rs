#![no_main]
use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;
use regol::{
    Bounds, FeatureId, Geometry, Latitude, Library, LonLat, Longitude, Point, Polygon, Query,
    units::{angle::degree, length::meter},
};
use regol_overpass::{Request, compile_request};
use serde_json::{Value, json};
use std::collections::HashSet;

mod overpass_support;
use overpass_support::{CollectedGroup, GEOGRAPHY, MONACO, MONACO_WINDOW, collect_serial};

fn run_plan_ids_on(lib: &Library<&'static [u8]>, plan: Value) -> HashSet<FeatureId> {
    let req: Request = serde_json::from_value(plan).expect("valid differential plan");
    let mut groups = collect_serial(lib, req, 200_000).expect("plan executes cleanly");
    assert_eq!(groups.len(), 1);
    let CollectedGroup::Features(ids) = groups.remove(0) else {
        panic!("expected feature group");
    };
    ids.into_iter().collect()
}

fn run_plan_ids(plan: Value) -> HashSet<FeatureId> {
    run_plan_ids_on(&MONACO, plan)
}

fn run_ql_ids(ql: &str) -> HashSet<FeatureId> {
    let req = compile_request(ql, Some(&[MONACO_WINDOW])).expect("valid differential QL");
    let mut groups = collect_serial(&MONACO, req, 200_000).expect("QL executes cleanly");
    assert_eq!(groups.len(), 1);
    let CollectedGroup::Features(ids) = groups.remove(0) else {
        panic!("expected feature group");
    };
    ids.into_iter().collect()
}

fn pt(lon: f64, lat: f64) -> Point {
    LonLat {
        longitude: Longitude::new::<degree>(lon).unwrap(),
        latitude: Latitude::new::<degree>(lat).unwrap(),
    }
    .project()
}

fn check_shape_metrics(u: &mut Unstructured<'_>) -> arbitrary::Result<()> {
    let n = u.int_in_range(0..=12)?;
    let mut pts = Vec::with_capacity(n);
    for _ in 0..n {
        let lon = f64::from(u.int_in_range(-1799..=1799)?) / 10.0;
        let lat = f64::from(u.int_in_range(-849..=849)?) / 10.0;
        pts.push(pt(lon, lat));
    }
    let line = Geometry::LineString(pts.clone());
    if let Some(s) = line.straightness() {
        assert!((0.0..=1.0).contains(&s), "straightness out of range: {s}");
    }
    let turn = line.total_turn_degrees();
    assert!(turn.is_finite() && turn >= 0.0, "invalid turn: {turn}");
    if let Some(b) = line.bearing() {
        assert!((0.0..360.0).contains(&b), "bearing out of range: {b}");
    }
    assert_eq!(line.vertex_count(), pts.len());
    assert_eq!(line.compactness(), None);

    if pts.len() >= 3 {
        let mut ring = pts.clone();
        ring.push(pts[0]);
        let poly = Geometry::Polygon(Polygon {
            exterior: ring,
            interiors: Vec::new(),
        });
        if let Some(c) = poly.compactness() {
            assert!((0.0..=1.0).contains(&c), "compactness out of range: {c}");
        }
        assert_eq!(poly.straightness(), None);
        assert_eq!(poly.bearing(), None);
        assert_eq!(poly.total_turn_degrees(), 0.0);
    }

    if pts.len() >= 2 {
        let min_x = pts[0].x.min(pts[1].x);
        let max_x = pts[0].x.max(pts[1].x);
        let min_y = pts[0].y.min(pts[1].y);
        let max_y = pts[0].y.max(pts[1].y);
        let diag = Bounds::new(min_x, min_y, max_x, max_y)
            .unwrap()
            .diagonal()
            .get::<meter>();
        assert!(diag.is_finite() && diag >= 0.0, "invalid diagonal: {diag}");
    }
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    let mut u = Unstructured::new(data);
    let Ok(mode) = u.int_in_range(0..=8) else {
        return;
    };
    match mode {
        // 0. Single-pass annulus == two-pass difference (Plan + Overpass QL).
        0 => {
            let Ok(a) = u.int_in_range(0..=600) else {
                return;
            };
            let Ok(b) = u.int_in_range(0..=600) else {
                return;
            };
            let (min_m, max_m) = if a <= b { (a, b) } else { (b, a) };
            let Ok(use_ql) = u.arbitrary::<bool>() else {
                return;
            };
            if use_ql {
                let single = run_ql_ids(&format!(
                    "node[highway=bus_stop]({{{{bbox}}}})->.s;\
                     nwr[amenity=cafe]({{{{bbox}}}})(around.s:{min_m}..{max_m});\
                     out;"
                ));
                let two_pass = if min_m == 0 {
                    run_ql_ids(&format!(
                        "node[highway=bus_stop]({{{{bbox}}}})->.s;\
                         nwr[amenity=cafe]({{{{bbox}}}})(around.s:{max_m});\
                         out;"
                    ))
                } else {
                    run_ql_ids(&format!(
                        "node[highway=bus_stop]({{{{bbox}}}})->.s;\
                         nwr[amenity=cafe]({{{{bbox}}}})(around.s:{max_m})->.far;\
                         nwr[amenity=cafe]({{{{bbox}}}})(around.s:{min_m})->.close;\
                         (.far; - .close;);\
                         out;"
                    ))
                };
                assert_eq!(single, two_pass, "QL annulus mismatch for {min_m}..{max_m}");
            } else {
                let single = run_plan_ids(json!({
                    "windows": [MONACO_WINDOW],
                    "show": ["c"],
                    "sets": [
                        {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                        {"name": "c", "source": "na[amenity=cafe]", "filters": [
                            {"predicate": "within_distance", "reference": "s", "minMeters": min_m as f64, "meters": max_m as f64}
                        ]}
                    ]
                }));
                let two_pass = if min_m == 0 {
                    run_plan_ids(json!({
                        "windows": [MONACO_WINDOW],
                        "show": ["c"],
                        "sets": [
                            {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                            {"name": "c", "source": "na[amenity=cafe]", "filters": [
                                {"predicate": "within_distance", "reference": "s", "meters": max_m as f64}
                            ]}
                        ]
                    }))
                } else {
                    run_plan_ids(json!({
                        "windows": [MONACO_WINDOW],
                        "show": ["ann"],
                        "sets": [
                            {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                            {"name": "far", "source": "na[amenity=cafe]", "filters": [
                                {"predicate": "within_distance", "reference": "s", "meters": max_m as f64}
                            ]},
                            {"name": "close", "source": "na[amenity=cafe]", "filters": [
                                {"predicate": "within_distance", "reference": "s", "meters": min_m as f64}
                            ]},
                            {"name": "ann", "source": "", "difference": ["far", "close"], "filters": []}
                        ]
                    }))
                };
                assert_eq!(
                    single, two_pass,
                    "Plan annulus mismatch for {min_m}..{max_m}"
                );
            }
        }
        // 1. Bearing cone partition & clear_cone complement on point references.
        1 => {
            let Ok(radius) = u.int_in_range(10..=400) else {
                return;
            };
            let Ok(lo) = u.int_in_range(0..=360) else {
                return;
            };
            let Ok(hi) = u.int_in_range(0..=360) else {
                return;
            };
            let in_cone = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["c"],
                "sets": [
                    {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                    {"name": "c", "source": "n[amenity=cafe]", "filters": [
                        {"predicate": "within_distance", "reference": "s", "meters": radius as f64, "bearing": [lo as f64, hi as f64]}
                    ]}
                ]
            }));
            let clear = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["c"],
                "sets": [
                    {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                    {"name": "c", "source": "n[amenity=cafe]", "filters": [
                        {"predicate": "clear_cone", "reference": "s", "meters": radius as f64, "bearing": [lo as f64, hi as f64]}
                    ]}
                ]
            }));
            let all = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["c"],
                "sets": [{"name": "c", "source": "n[amenity=cafe]", "filters": []}]
            }));
            assert!(
                in_cone.is_disjoint(&clear),
                "cone/clear overlap for r={radius}, {lo}..{hi}"
            );
            assert_eq!(
                in_cone.len() + clear.len(),
                all.len(),
                "cone/clear not exact complement for r={radius}, {lo}..{hi}"
            );
        }
        // 2. Multi-around == chained around (including random radii, annuli, bearings).
        2 => {
            let Ok(r1) = u.int_in_range(50..=300) else {
                return;
            };
            let Ok(r2) = u.int_in_range(50..=300) else {
                return;
            };
            let Ok(lo) = u.int_in_range(0..=360) else {
                return;
            };
            let Ok(hi) = u.int_in_range(0..=360) else {
                return;
            };
            let combined = run_ql_ids(&format!(
                "node[highway=bus_stop]({{{{bbox}}}})->.a;\
                 node[amenity=bench]({{{{bbox}}}})->.b;\
                 nwr[amenity=cafe]({{{{bbox}}}})(around.a:{r1}, bearing:{lo}..{hi})(around.b:{r2});\
                 out;"
            ));
            let chained = run_ql_ids(&format!(
                "node[highway=bus_stop]({{{{bbox}}}})->.a;\
                 node[amenity=bench]({{{{bbox}}}})->.b;\
                 nwr[amenity=cafe]({{{{bbox}}}})(around.a:{r1}, bearing:{lo}..{hi})->.tmp;\
                 nwr.tmp(around.b:{r2});\
                 out;"
            ));
            assert_eq!(
                combined, chained,
                "multi-around mismatch for r1={r1}, r2={r2}, {lo}..{hi}"
            );
        }
        // 3. to_right_of and to_left_of are disjoint and within_distance is a superset.
        3 => {
            let Ok(radius) = u.int_in_range(1..=100) else {
                return;
            };
            let right = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["c"],
                "sets": [
                    {"name": "roads", "source": "w[highway][oneway=yes]", "filters": []},
                    {"name": "c", "source": "n[amenity=cafe]", "filters": [
                        {"predicate": "to_right_of", "reference": "roads", "meters": radius as f64}
                    ]}
                ]
            }));
            let left = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["c"],
                "sets": [
                    {"name": "roads", "source": "w[highway][oneway=yes]", "filters": []},
                    {"name": "c", "source": "n[amenity=cafe]", "filters": [
                        {"predicate": "to_left_of", "reference": "roads", "meters": radius as f64}
                    ]}
                ]
            }));
            let within = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["c"],
                "sets": [
                    {"name": "roads", "source": "w[highway][oneway=yes]", "filters": []},
                    {"name": "c", "source": "n[amenity=cafe]", "filters": [
                        {"predicate": "within_distance", "reference": "roads", "meters": radius as f64}
                    ]}
                ]
            }));
            assert!(
                right.is_disjoint(&left),
                "to_right_of/to_left_of overlap at r={radius}"
            );
            assert!(
                right.is_subset(&within),
                "to_right_of not subset of within_distance at r={radius}"
            );
            assert!(
                left.is_subset(&within),
                "to_left_of not subset of within_distance at r={radius}"
            );
        }
        // 4. minCount monotonicity.
        4 => {
            let Ok(radius) = u.int_in_range(20..=300) else {
                return;
            };
            let Ok(k) = u.int_in_range(1usize..=5) else {
                return;
            };
            let at_k = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["c"],
                "sets": [
                    {"name": "b", "source": "n[amenity=bench]", "filters": []},
                    {"name": "c", "source": "na[amenity=cafe]", "filters": [
                        {"predicate": "within_distance", "reference": "b", "meters": radius as f64, "minCount": k}
                    ]}
                ]
            }));
            let at_k1 = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["c"],
                "sets": [
                    {"name": "b", "source": "n[amenity=bench]", "filters": []},
                    {"name": "c", "source": "na[amenity=cafe]", "filters": [
                        {"predicate": "within_distance", "reference": "b", "meters": radius as f64, "minCount": k + 1}
                    ]}
                ]
            }));
            assert!(
                at_k1.is_subset(&at_k),
                "minCount not monotone at r={radius}, k={k}"
            );
        }
        // 5. Synthetic geometry shape metric invariants.
        5 => {
            let _ = check_shape_metrics(&mut u);
        }
        // 6. Bearing cone on non-point candidates (ways/areas) with [0, 360] == no bearing
        //    (modulo coincident-centroid features), and complementary cone union covers all.
        6 => {
            let Ok(radius) = u.int_in_range(20..=300) else {
                return;
            };
            let Ok(split) = u.int_in_range(0..=360) else {
                return;
            };
            let any_dir = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["w"],
                "sets": [
                    {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                    {"name": "w", "source": "w[highway]", "filters": [
                        {"predicate": "within_distance", "reference": "s", "meters": radius as f64}
                    ]}
                ]
            }));
            let half_a = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["w"],
                "sets": [
                    {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                    {"name": "w", "source": "w[highway]", "filters": [
                        {"predicate": "within_distance", "reference": "s", "meters": radius as f64, "bearing": [0.0, split as f64]}
                    ]}
                ]
            }));
            let half_b = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["w"],
                "sets": [
                    {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                    {"name": "w", "source": "w[highway]", "filters": [
                        {"predicate": "within_distance", "reference": "s", "meters": radius as f64, "bearing": [split as f64, 360.0]}
                    ]}
                ]
            }));
            let full = run_plan_ids(json!({
                "windows": [MONACO_WINDOW],
                "show": ["w"],
                "sets": [
                    {"name": "s", "source": "n[highway=bus_stop]", "filters": []},
                    {"name": "w", "source": "w[highway]", "filters": [
                        {"predicate": "within_distance", "reference": "s", "meters": radius as f64, "bearing": [0.0, 360.0]}
                    ]}
                ]
            }));
            let union: HashSet<_> = half_a.union(&half_b).copied().collect();
            assert_eq!(
                union, full,
                "way bearing partition mismatch at r={radius}, split={split}"
            );
            assert!(full.is_subset(&any_dir));
        }
        // 7. Dateline / polar fixture (geography.gol) annulus & bearing parity.
        7 => {
            let Ok(a) = u.int_in_range(0..=5000) else {
                return;
            };
            let Ok(b) = u.int_in_range(0..=5000) else {
                return;
            };
            let (min_m, max_m) = if a <= b { (a, b) } else { (b, a) };
            let single = run_plan_ids_on(
                &GEOGRAPHY,
                json!({
                    "show": ["c"],
                    "sets": [
                        {"name": "r", "source": "n", "filters": []},
                        {"name": "c", "source": "*", "filters": [
                            {"predicate": "within_distance", "reference": "r", "minMeters": min_m as f64, "meters": max_m as f64}
                        ]}
                    ]
                }),
            );
            let two_pass = if min_m == 0 {
                run_plan_ids_on(
                    &GEOGRAPHY,
                    json!({
                        "show": ["c"],
                        "sets": [
                            {"name": "r", "source": "n", "filters": []},
                            {"name": "c", "source": "*", "filters": [
                                {"predicate": "within_distance", "reference": "r", "meters": max_m as f64}
                            ]}
                        ]
                    }),
                )
            } else {
                run_plan_ids_on(
                    &GEOGRAPHY,
                    json!({
                        "show": ["ann"],
                        "sets": [
                            {"name": "r", "source": "n", "filters": []},
                            {"name": "far", "source": "*", "filters": [
                                {"predicate": "within_distance", "reference": "r", "meters": max_m as f64}
                            ]},
                            {"name": "close", "source": "*", "filters": [
                                {"predicate": "within_distance", "reference": "r", "meters": min_m as f64}
                            ]},
                            {"name": "ann", "source": "", "difference": ["far", "close"], "filters": []}
                        ]
                    }),
                )
            };
            assert_eq!(
                single, two_pass,
                "geography.gol annulus mismatch for {min_m}..{max_m}"
            );
        }
        // 8. GOQL OR-key & case-insensitive substring differential equivalence.
        _ => {
            let keys = ["name", "brand", "operator", "amenity", "highway", "cuisine"];
            let vals = ["monaco", "cafe", "café", "park", "bus_stop", "no", "yes"];
            let Ok(k1) = u.choose(&keys) else { return };
            let Ok(k2) = u.choose(&keys) else { return };
            let Ok(v) = u.choose(&vals) else { return };
            let eval = |q: &str| -> HashSet<FeatureId> {
                Query::parse(q)
                    .unwrap()
                    .prepare(&MONACO)
                    .unwrap()
                    .in_bounds(Bounds::WORLD)
                    .map(|f| f.unwrap().id())
                    .collect()
            };
            // [k1|k2~=v] == [k1~=v],[k2~=v]
            let or_ci = eval(&format!(r#"nwa[{k1}|{k2}~="{v}"]"#));
            let manual_ci = eval(&format!(r#"nwa[{k1}~="{v}"],nwa[{k2}~="{v}"]"#));
            assert_eq!(or_ci, manual_ci, "OR-key ~= mismatch for {k1}|{k2}~={v}");
            // [k1|k2!~=v] == [k1!~=v][k2!~=v] and complement of [k1|k2~=v]
            let neg_or = eval(&format!(r#"nwa[{k1}|{k2}!~="{v}"]"#));
            let neg_and = eval(&format!(r#"nwa[{k1}!~="{v}"][{k2}!~="{v}"]"#));
            assert_eq!(
                neg_or, neg_and,
                "De Morgan !~= mismatch for {k1}|{k2}!~={v}"
            );
            assert!(or_ci.is_disjoint(&neg_or));
            // [!k1|k2] == [!k1][!k2]
            assert_eq!(
                eval(&format!("nwa[!{k1}|{k2}]")),
                eval(&format!("nwa[!{k1}][!{k2}]")),
                "De Morgan ![k1|k2] mismatch"
            );
        }
    }
});
