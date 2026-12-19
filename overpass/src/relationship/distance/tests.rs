use super::*;
use crate::geometry::geographic_point;

fn point(lon: f64, lat: f64) -> Point {
    geographic_point([lon, lat]).unwrap().project()
}

fn check(candidate: &Geometry, reference: &Geometry, meters: f64, expected: bool) {
    let threshold = Length::new::<meter>(meters);
    let refs = vec![Geometry::Collection(vec![]), reference.clone()];
    let oracle = SpatialFilter::new(
        SpatialPredicate::WithinDistance(threshold),
        &Geometry::Collection(refs.clone()),
    )
    .unwrap();
    assert_eq!(oracle.matches_geometry(candidate).unwrap(), expected);
    let index = DistanceIndex::new(refs, threshold, &|| Ok(())).unwrap();
    assert_eq!(index.matches(candidate, &|| Ok(())).unwrap(), expected);
}

#[test]
fn exact_threshold_and_zero_distance_across_the_dateline() {
    let east = Geometry::Point(Point {
        x: i32::MAX - 10,
        y: 0,
    });
    let west = Geometry::Point(Point {
        x: i32::MIN + 10,
        y: 0,
    });
    let meters = west.distance(&east).unwrap().get::<meter>();
    check(&west, &east, meters, true);
    check(&west, &east, meters.next_down(), false);
    check(
        &Geometry::Point(Point { x: i32::MIN, y: 0 }),
        &Geometry::Point(Point { x: i32::MAX, y: 0 }),
        0.0,
        true,
    );
}

#[test]
fn spherical_arcs_and_polygon_interiors_survive_pruning() {
    let arc = Geometry::LineString(vec![point(-45.0, 80.0), point(45.0, 80.0)]);
    // The midpoint of the shorter arc is nearly three degrees north of both endpoints.
    let latitude = (80_f64.to_radians().tan() / 45_f64.to_radians().cos())
        .atan()
        .to_degrees();
    let middle = Geometry::Point(point(0.0, latitude));
    check(&middle, &arc, 1.0, true);
    check(&arc, &middle, 1.0, true);

    let ring = |d: f64| {
        vec![
            point(-d, -d),
            point(d, -d),
            point(d, d),
            point(-d, d),
            point(-d, -d),
        ]
    };
    let area = Geometry::MultiPolygon(vec![Polygon {
        exterior: ring(2.0),
        interiors: vec![ring(1.0)],
    }]);
    let inside = Geometry::Point(point(1.5, 0.0));
    let hole = Geometry::Point(point(0.0, 0.0));
    check(&inside, &area, 0.0, true);
    check(&area, &inside, 0.0, true);
    check(&hole, &area, 100.0, false);
    check(&Geometry::Collection(vec![]), &area, f64::MAX, false);

    let long_arc = Geometry::LineString(vec![point(-80.0, 0.0), point(80.0, 0.0)]);
    check(&hole, &long_arc, 0.0, true);
}

#[test]
fn sparse_points_only_visit_local_references() {
    let stops = (-1000..=1000)
        .map(|i| Geometry::Point(point(f64::from(i) * 0.01, 51.5)))
        .collect();
    let index = DistanceIndex::new(stops, Length::new::<meter>(100.0), &|| Ok(())).unwrap();
    let cafe = Geometry::Point(point(0.0, 51.5004));
    assert_eq!(index.nearby(bounds(&cafe).unwrap()).count(), 1);
    assert!(index.matches(&cafe, &|| Ok(())).unwrap());
    assert!(index.matches(&cafe, &|| Err("cancelled".into())).is_err());
}

#[test]
fn bearing_cone_does_not_prune_non_point_candidates_far_from_centroid() {
    // 2 km east-west line centered at (0, 0); reference point is ~50 m east of the east end
    // (~1050 m from centroid), well outside a 100 m wedge around the centroid.
    let beach = Geometry::LineString(vec![point(-0.009, 0.0), point(0.009, 0.0)]);
    let peak = Geometry::Point(point(0.00945, 0.0));
    let index = DistanceIndex::with_options(
        vec![peak],
        Length::new::<meter>(100.0),
        None,
        Some([45.0, 135.0]),
        1,
        &|| Ok(()),
    )
    .unwrap();
    assert!(index.matches(&beach, &|| Ok(())).unwrap());
}

#[test]
fn annulus_excludes_exact_min_distance_consistently() {
    let origin = Geometry::Point(point(0.0, 0.0));
    let target_pt = Geometry::Point(point(0.001, 0.0));
    let target_line = Geometry::LineString(vec![point(0.001, 0.0), point(0.002, 0.0)]);
    let exact_m = origin.distance(&target_pt).unwrap().get::<meter>();

    for reference in [target_pt, target_line] {
        // Exact d == min_threshold must be excluded (matching (min, max] two-pass difference).
        let at_min = DistanceIndex::with_options(
            vec![reference.clone()],
            Length::new::<meter>(exact_m + 50.0),
            Some(Length::new::<meter>(exact_m)),
            None,
            1,
            &|| Ok(()),
        )
        .unwrap();
        assert!(!at_min.matches(&origin, &|| Ok(())).unwrap());

        // Slightly smaller min_threshold includes the reference.
        let below_min = DistanceIndex::with_options(
            vec![reference],
            Length::new::<meter>(exact_m + 50.0),
            Some(Length::new::<meter>(exact_m - 1.0)),
            None,
            1,
            &|| Ok(()),
        )
        .unwrap();
        assert!(below_min.matches(&origin, &|| Ok(())).unwrap());
    }
}
