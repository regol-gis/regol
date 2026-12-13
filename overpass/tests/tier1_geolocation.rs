use regol::{
    Bounds, Geometry, Latitude, Library, LonLat, Longitude, Polygon,
    units::{angle::degree, length::meter},
};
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
fn geometry_shape_descriptors_behave_accurately() {
    let pt = |lon: f64, lat: f64| {
        LonLat {
            longitude: Longitude::new::<degree>(lon).unwrap(),
            latitude: Latitude::new::<degree>(lat).unwrap(),
        }
        .project()
    };

    // Straight line due east along equator (~111 km)
    let straight = Geometry::LineString(vec![pt(0.0, 0.0), pt(0.5, 0.0), pt(1.0, 0.0)]);
    assert!((straight.straightness().unwrap() - 1.0).abs() < 1e-6);
    assert!(straight.total_turn_degrees() < 1e-6);
    assert!((straight.bearing().unwrap() - 90.0).abs() < 1e-3);
    assert_eq!(straight.vertex_count(), 3);
    assert_eq!(straight.compactness(), None);

    // Due north line
    let north = Geometry::LineString(vec![pt(7.42, 43.73), pt(7.42, 43.74)]);
    assert!(north.bearing().unwrap() < 0.01 || north.bearing().unwrap() > 359.99);

    // 3-turn spiral (square coil: 90° × 8 turns = 720°)
    let mut spiral_pts = Vec::new();
    for step in 0..=12 {
        let angle = (step as f64) * std::f64::consts::FRAC_PI_2;
        let r = 0.0005 + (step as f64) * 0.00005;
        spiral_pts.push(pt(7.42 + r * angle.cos(), 43.73 + r * angle.sin()));
    }
    let spiral = Geometry::LineString(spiral_pts);
    assert!(spiral.total_turn_degrees() > 800.0);
    assert!(spiral.straightness().unwrap() < 0.25);

    // Square polygon compactness ~ pi / 4 = 0.7854
    let d = 0.001;
    let sq = Geometry::Polygon(Polygon {
        exterior: vec![pt(0.0, 0.0), pt(d, 0.0), pt(d, d), pt(0.0, d), pt(0.0, 0.0)],
        interiors: Vec::new(),
    });
    let comp = sq.compactness().unwrap();
    assert!(
        (comp - std::f64::consts::FRAC_PI_4).abs() < 0.01,
        "square compactness={comp}"
    );
    assert_eq!(sq.bearing(), None);
    assert_eq!(sq.straightness(), None);

    // Bounds diagonal matches SW->NE great-circle distance
    let b = Bounds {
        min: pt(7.41, 43.72),
        max: pt(7.44, 43.75),
    };
    let diag = b.diagonal().get::<meter>();
    let direct = Geometry::Point(b.min)
        .distance(&Geometry::Point(b.max))
        .unwrap()
        .get::<meter>();
    assert!((diag - direct).abs() < 1e-3);
}

#[test]
fn single_pass_annulus_matches_two_pass_difference_in_overpass_and_goql_plans() {
    let lib = Library::new(MONACO).unwrap();

    // Overpass QL annulus: cafes 150..400m from bus stops
    let two_pass = ids_from_ql(
        &lib,
        r#"
        node[highway=bus_stop]({{bbox}})->.stops;
        nwr[amenity=cafe]({{bbox}})(around.stops:400)->.near;
        nwr[amenity=cafe]({{bbox}})(around.stops:150)->.close;
        (.near; - .close;);
        out;
        "#,
    )
    .unwrap();
    let single_pass = ids_from_ql(
        &lib,
        r#"
        node[highway=bus_stop]({{bbox}})->.stops;
        nwr[amenity=cafe]({{bbox}})(around.stops:150..400);
        out;
        "#,
    )
    .unwrap();
    assert!(!single_pass.is_empty());
    assert_eq!(single_pass, two_pass);

    // Overpass QL literal-point annulus
    let pt_two_pass = ids_from_ql(
        &lib,
        r#"
        node[amenity=cafe]({{bbox}})(around:500,43.7384,7.4246)->.near;
        node[amenity=cafe]({{bbox}})(around:200,43.7384,7.4246)->.close;
        (.near; - .close;);
        out;
        "#,
    )
    .unwrap();
    let pt_single_pass = ids_from_ql(
        &lib,
        r#"
        node[amenity=cafe]({{bbox}})(around:200..500,43.7384,7.4246);
        out;
        "#,
    )
    .unwrap();
    assert!(!pt_single_pass.is_empty());
    assert_eq!(pt_single_pass, pt_two_pass);

    // GOQL Plan JSON single-pass annulus matches near | except(close)
    let plan_two_pass = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["annulus"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "near", "source": "na[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "stops", "meters": 400.0}
                ]},
                {"name": "close", "source": "na[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "stops", "meters": 150.0}
                ]},
                {"name": "annulus", "source": "", "difference": ["near", "close"], "filters": []}
            ]
        }),
    )
    .unwrap();
    let plan_single_pass = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["annulus"],
            "sets": [
                {"name": "stops", "source": "n[highway=bus_stop]", "filters": []},
                {"name": "annulus", "source": "na[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "stops", "minMeters": 150.0, "meters": 400.0}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(!plan_single_pass.is_empty());
    assert_eq!(plan_single_pass, plan_two_pass);
}

#[test]
fn min_count_filters_spatial_matches_by_cardinality() {
    let lib = Library::new(MONACO).unwrap();

    let count1 = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["cafes"],
            "sets": [
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "cafes", "source": "na[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "benches", "meters": 150.0, "minCount": 1}
                ]}
            ]
        }),
    )
    .unwrap();
    let count3 = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["cafes"],
            "sets": [
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "cafes", "source": "na[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "benches", "meters": 150.0, "minCount": 3}
                ]}
            ]
        }),
    )
    .unwrap();
    let count999 = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["cafes"],
            "sets": [
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "cafes", "source": "na[amenity=cafe]", "filters": [
                    {"predicate": "within_distance", "reference": "benches", "meters": 150.0, "minCount": 999}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(!count1.is_empty());
    assert!(!count3.is_empty());
    assert!(count3.is_subset(&count1));
    assert!(count3.len() < count1.len());
    assert!(count999.is_empty());

    // Topological predicate with minCount (parks containing >= 2 benches vs >= 1 bench)
    let parks_1 = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["parks"],
            "sets": [
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "parks", "source": "a[leisure=park,garden]", "filters": [
                    {"predicate": "contains", "reference": "benches", "minCount": 1}
                ]}
            ]
        }),
    )
    .unwrap();
    let parks_2 = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["parks"],
            "sets": [
                {"name": "benches", "source": "n[amenity=bench]", "filters": []},
                {"name": "parks", "source": "a[leisure=park,garden]", "filters": [
                    {"predicate": "contains", "reference": "benches", "minCount": 2}
                ]}
            ]
        }),
    )
    .unwrap();
    assert!(!parks_1.is_empty());
    assert!(parks_2.is_subset(&parks_1));
    assert!(parks_2.len() <= parks_1.len());
}

#[test]
fn geometry_metrics_work_in_overpass_if_and_goql_where_conditions() {
    let lib = Library::new(MONACO).unwrap();

    // Long straight roads in Monaco via Overpass (if:...)
    let overpass_roads = ids_from_ql(
        &lib,
        r#"
        way[highway]({{bbox}})(if:bbox_diag() >= 100 && length() >= 150 && straightness() >= 0.92 && vertex_count() >= 2);
        out;
        "#,
    )
    .unwrap();
    assert!(!overpass_roads.is_empty());

    // Exact same metric condition via GOQL Plan Filter::Condition
    let plan_roads = ids_from_plan(
        &lib,
        json!({
            "windows": [WINDOW],
            "show": ["roads"],
            "sets": [
                {"name": "roads", "source": "w[highway]", "filters": [
                    {"condition": "bbox_diag() >= 100 && length() >= 150 && straightness() >= 0.92 && vertex_count() >= 2"}
                ]}
            ]
        }),
    )
    .unwrap();
    assert_eq!(plan_roads, overpass_roads);

    // Compact polygons (area + perimeter + compactness)
    let compact_buildings = ids_from_ql(
        &lib,
        r#"
        way[building]({{bbox}})(if:area() >= 200 && perimeter() >= 40 && compactness() >= 0.7);
        out;
        "#,
    )
    .unwrap();
    assert!(!compact_buildings.is_empty());

    // Curvy ways via total_turn_deg() and directed bearing()
    let curvy_roads = ids_from_ql(
        &lib,
        r#"
        way[highway]({{bbox}})(if:total_turn_deg() >= 180 && bearing() >= 0 && bearing() < 360);
        out;
        "#,
    )
    .unwrap();
    assert!(!curvy_roads.is_empty());
}

#[test]
fn invalid_tier1_options_are_rejected() {
    let lib = Library::new(MONACO).unwrap();

    assert!(
        compile_request(
            "node({{bbox}})(around:500..100,43.73,7.42); out;",
            Some(&[WINDOW])
        )
        .is_err()
    );

    for bad_filter in [
        json!({"predicate": "within_distance", "reference": "a", "minMeters": 500.0, "meters": 100.0}),
        json!({"predicate": "within_distance", "reference": "a", "meters": 100.0, "minCount": 0}),
        json!({"predicate": "disjoint", "reference": "a", "minCount": 2}),
        json!({"predicate": "intersects", "reference": "a", "minMeters": 10.0}),
        json!({"condition": "length() >"}),
    ] {
        let err = ids_from_plan(
            &lib,
            json!({
                "windows": [WINDOW],
                "show": ["b"],
                "sets": [
                    {"name": "a", "source": "n[amenity=bench]", "filters": []},
                    {"name": "b", "source": "n[amenity=cafe]", "filters": [bad_filter]}
                ]
            }),
        );
        assert!(err.is_err(), "expected error for {bad_filter}");
    }
}
