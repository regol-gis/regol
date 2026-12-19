use crate::{MAX_VERTICES, geometry, usable_geometry, with_geometry_reads};
use regol::{
    Bounds, Feature, FeatureId, Geometry, Latitude, LonLat, Longitude, Point, Polygon,
    SpatialFilter, SpatialPredicate,
    source::Source,
    units::{
        Length,
        angle::{degree, radian},
        length::meter,
    },
};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};
use std::{collections::HashSet, f64::consts::PI};

const EARTH_RADIUS: f64 = 6_371_008.8;
const PADDING: f64 = 4e-9;
const MAX_MERCATOR_LAT_DEG: f64 = 85.051_128_779_806_59;

pub(crate) fn unit_vector(p: Point) -> [f64; 3] {
    let pos = p.lon_lat();
    let (sin_lon, cos_lon) = pos.longitude.get::<radian>().sin_cos();
    let (sin_lat, cos_lat) = pos.latitude.get::<radian>().sin_cos();
    [cos_lat * cos_lon, cos_lat * sin_lon, sin_lat]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn initial_bearing_deg(from: Point, to: Point) -> Option<f64> {
    if from == to {
        return None;
    }
    let f = from.lon_lat();
    let t = to.lon_lat();
    let lon1 = f.longitude.get::<radian>();
    let lat1 = f.latitude.get::<radian>();
    let lon2 = t.longitude.get::<radian>();
    let lat2 = t.latitude.get::<radian>();
    let dlon = lon2 - lon1;
    let y = dlon.sin() * lat2.cos();
    let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlon.cos();
    if x == 0.0 && y == 0.0 {
        return None;
    }
    let deg = y.atan2(x).to_degrees().rem_euclid(360.0);
    Some(if deg >= 360.0 { 0.0 } else { deg })
}

pub(crate) fn bearing_in_range(az: f64, lo: f64, hi: f64) -> bool {
    let az = az.rem_euclid(360.0);
    let az = if az >= 360.0 { 0.0 } else { az };
    if lo == 0.0 && hi == 360.0 {
        return true;
    }
    let lo = lo.rem_euclid(360.0);
    let hi = hi.rem_euclid(360.0);
    if lo <= hi {
        az >= lo && az <= hi
    } else {
        az >= lo || az <= hi
    }
}

pub(crate) fn validate_bearing([lo, hi]: [f64; 2]) -> Result<[f64; 2], String> {
    if !lo.is_finite()
        || !hi.is_finite()
        || !(0.0..=360.0).contains(&lo)
        || !(0.0..=360.0).contains(&hi)
    {
        return Err("Bearing angles must be in degrees between 0 and 360.".into());
    }
    Ok([lo, hi])
}

fn destination_point(origin: Point, radius_m: f64, azimuth_deg: f64) -> Option<Point> {
    let pos = origin.lon_lat();
    let lat1 = pos.latitude.get::<radian>();
    let lon1 = pos.longitude.get::<radian>();
    let ang = (radius_m / EARTH_RADIUS).min(PI * 0.49);
    let az = azimuth_deg.to_radians();
    let sin_lat2 = (lat1.sin() * ang.cos() + lat1.cos() * ang.sin() * az.cos()).clamp(-1.0, 1.0);
    let lat2 = sin_lat2.asin();
    let lon2 = lon1 + (az.sin() * ang.sin() * lat1.cos()).atan2(ang.cos() - lat1.sin() * sin_lat2);
    let lat_deg = lat2
        .to_degrees()
        .clamp(-MAX_MERCATOR_LAT_DEG, MAX_MERCATOR_LAT_DEG);
    let lon_deg = ((lon2.to_degrees() + 180.0).rem_euclid(360.0)) - 180.0;
    let lon_deg = if lon_deg == -180.0 && lon2 > 0.0 {
        180.0
    } else {
        lon_deg
    };
    Some(
        LonLat {
            longitude: Longitude::new::<degree>(lon_deg).ok()?,
            latitude: Latitude::new::<degree>(lat_deg).ok()?,
        }
        .project(),
    )
}

fn bearing_span_deg(lo: f64, hi: f64) -> f64 {
    if lo == 0.0 && hi == 360.0 {
        return 360.0;
    }
    let lo = lo.rem_euclid(360.0);
    let hi = hi.rem_euclid(360.0);
    if lo <= hi { hi - lo } else { (360.0 - lo) + hi }
}

pub(crate) fn wedge_polygon(origin: Point, radius_m: f64, [lo, hi]: [f64; 2]) -> Option<Geometry> {
    if radius_m <= 0.0 {
        return Some(Geometry::Point(origin));
    }
    let span = bearing_span_deg(lo, hi);
    if span == 0.0 {
        let dest = destination_point(origin, radius_m, lo.rem_euclid(360.0))?;
        return Some(Geometry::LineString(vec![origin, dest]));
    }
    let steps = ((span / 15.0).ceil() as usize).clamp(2, 24);
    if span >= 360.0 {
        let mut ring = Vec::with_capacity(steps + 1);
        for i in 0..steps {
            let az = (lo + 360.0 * (i as f64 / steps as f64)).rem_euclid(360.0);
            ring.push(destination_point(origin, radius_m, az)?);
        }
        if let Some(&first) = ring.first() {
            ring.push(first);
        }
        return Some(Geometry::Polygon(Polygon {
            exterior: ring,
            interiors: Vec::new(),
        }));
    }
    let mut ring = Vec::with_capacity(steps + 3);
    ring.push(origin);
    for i in 0..=steps {
        let az = (lo + span * (i as f64 / steps as f64)).rem_euclid(360.0);
        ring.push(destination_point(origin, radius_m, az)?);
    }
    ring.push(origin);
    Some(Geometry::Polygon(Polygon {
        exterior: ring,
        interiors: Vec::new(),
    }))
}

pub(crate) fn wedge_aabb_if_tight(
    origin: Point,
    radius_m: f64,
    range: [f64; 2],
) -> Option<AABB<[f64; 3]>> {
    // Keep wedge broad-phase strictly within radii and latitudes where
    // destination_point never clamps and the linear sagitta margin exceeds
    // the spherical chord bulge (1 - cos(r/2)).
    if radius_m > 500_000.0 || origin.lon_lat().latitude.get::<degree>().abs() > 80.0 {
        return None;
    }
    Some(wedge_aabb(origin, radius_m, range))
}

pub(crate) fn wedge_aabb(origin: Point, radius_m: f64, [lo, hi]: [f64; 2]) -> AABB<[f64; 3]> {
    let ov = unit_vector(origin);
    let mut min = ov;
    let mut max = ov;
    let span = bearing_span_deg(lo, hi);
    let steps = ((span / 15.0).ceil() as usize).clamp(2, 24);
    for i in 0..=steps {
        let az = (lo + span * (i as f64 / steps as f64)).rem_euclid(360.0);
        if let Some(p) = destination_point(origin, radius_m, az) {
            let v = unit_vector(p);
            for k in 0..3 {
                min[k] = min[k].min(v[k]);
                max[k] = max[k].max(v[k]);
            }
        }
    }
    // Slight chord-sagitta padding for curved outer arc between sample points.
    let sagitta = ((radius_m / EARTH_RADIUS) * 0.05).max(PADDING);
    AABB::from_corners(
        min.map(|v| (v - sagitta).max(-1.0)),
        max.map(|v| (v + sagitta).min(1.0)),
    )
}

pub(crate) struct ClearConeIndex {
    references: RTree<GeomWithData<Rectangle<[f64; 3]>, Geometry>>,
    meters: f64,
    bearing: [f64; 2],
}

impl ClearConeIndex {
    pub(crate) fn from_geometries(
        geometries: Vec<Geometry>,
        meters: f64,
        bearing: [f64; 2],
        check: &impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut entries = Vec::with_capacity(geometries.len());
        for g in geometries {
            check()?;
            if let Some(b) = super::distance::geometry_bounds(&g) {
                entries.push(GeomWithData::new(b.into(), g));
            }
        }
        Ok(Self {
            references: RTree::bulk_load(entries),
            meters,
            bearing,
        })
    }

    pub(crate) fn matches(
        &self,
        candidate: &Geometry,
        check: &impl Fn() -> Result<(), String>,
    ) -> regol::Result<bool> {
        let Some(origin) = candidate.centroid() else {
            return Ok(true);
        };
        let search = wedge_aabb_if_tight(origin, self.meters, self.bearing).unwrap_or_else(|| {
            let ov = unit_vector(origin);
            let pad = (self.meters / EARTH_RADIUS).min(2.0) + PADDING;
            AABB::from_corners(
                ov.map(|v| (v - pad).max(-1.0)),
                ov.map(|v| (v + pad).min(1.0)),
            )
        });
        let threshold = Length::new::<meter>(self.meters);
        let mut wedge_filter: Option<SpatialFilter> = None;
        for entry in self.references.locate_in_envelope_intersecting(search) {
            check().map_err(std::io::Error::other)?;
            match &entry.data {
                Geometry::Point(p) => {
                    if let Some(d) = Geometry::Point(origin).distance(&Geometry::Point(*p))
                        && d <= threshold
                        && initial_bearing_deg(origin, *p).is_some_and(|az| {
                            bearing_in_range(az, self.bearing[0], self.bearing[1])
                        })
                    {
                        return Ok(false);
                    }
                }
                other => {
                    if wedge_filter.is_none() {
                        let Some(wedge) = wedge_polygon(origin, self.meters, self.bearing) else {
                            continue;
                        };
                        wedge_filter =
                            Some(SpatialFilter::new(SpatialPredicate::Intersects, &wedge)?);
                    }
                    if wedge_filter.as_ref().unwrap().matches_geometry(other)? {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }
}

type PointEntry = GeomWithData<[f64; 3], Point>;

pub(crate) struct RelativeBearingIndex {
    anchors: RTree<PointEntry>,
    targets: RTree<PointEntry>,
    bearing: [f64; 2],
    max_distance: Option<Length>,
}

impl RelativeBearingIndex {
    pub(crate) fn from_sets<S: Source>(
        anchor_members: &[Feature<'_, S>],
        target_members: &[Feature<'_, S>],
        bearing: [f64; 2],
        max_distance: Option<f64>,
        skipped: &mut HashSet<FeatureId>,
        vertices: &mut usize,
        check: &impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut collect = |members: &[Feature<'_, S>]| -> Result<Vec<PointEntry>, String> {
            let mut out = Vec::with_capacity(members.len());
            for &f in members {
                check()?;
                let Some(g) = usable_geometry(
                    f.id(),
                    with_geometry_reads(f, |feat| feat.geometry()),
                    skipped,
                )?
                else {
                    continue;
                };
                *vertices += geometry::vertices(&g);
                if *vertices > MAX_VERTICES {
                    return Err(
                        "Reference vertex limit reached. Narrow the set or use a smaller bounding box."
                            .into(),
                    );
                }
                if let Some(c) = g.centroid() {
                    out.push(GeomWithData::new(unit_vector(c), c));
                }
            }
            Ok(out)
        };
        let anchors = collect(anchor_members)?;
        let targets = collect(target_members)?;
        let max_distance = max_distance.map(Length::new::<meter>);
        Ok(Self {
            anchors: RTree::bulk_load(anchors),
            targets: RTree::bulk_load(targets),
            bearing,
            max_distance,
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.anchors.size() == 0 || self.targets.size() == 0
    }

    pub(crate) fn matches(&self, candidate: &Geometry) -> regol::Result<bool> {
        let Some(p) = candidate.centroid() else {
            return Ok(false);
        };
        let pv = unit_vector(p);
        let Some(anchor) = self.anchors.nearest_neighbor(pv) else {
            return Ok(false);
        };
        let Some(target) = self.targets.nearest_neighbor(pv) else {
            return Ok(false);
        };
        if let Some(max_d) = self.max_distance {
            let gp = Geometry::Point(p);
            if gp
                .distance(&Geometry::Point(anchor.data))
                .is_none_or(|d| d > max_d)
                || gp
                    .distance(&Geometry::Point(target.data))
                    .is_none_or(|d| d > max_d)
            {
                return Ok(false);
            }
        }
        let Some(ba) = initial_bearing_deg(p, anchor.data) else {
            return Ok(false);
        };
        let Some(bt) = initial_bearing_deg(p, target.data) else {
            return Ok(false);
        };
        let rel = bt - ba;
        Ok(bearing_in_range(rel, self.bearing[0], self.bearing[1]))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Right,
}

type SegmentEntry = GeomWithData<Rectangle<[f64; 3]>, (Point, Point)>;

pub(crate) struct SideOfWayIndex {
    segments: RTree<SegmentEntry>,
    side: Side,
    threshold: Length,
    padding: f64,
}

impl SideOfWayIndex {
    pub(crate) fn from_geometries(
        geometries: &[Geometry],
        side: Side,
        meters: f64,
        check: &impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut entries = Vec::new();
        fn arc_rect(a: Point, b: Point) -> Rectangle<[f64; 3]> {
            let av = unit_vector(a);
            let bv = unit_vector(b);
            let cos_theta = dot(av, bv).clamp(-1.0, 1.0);
            if cos_theta <= 0.0 {
                return Rectangle::from_corners([-1.0; 3], [1.0; 3]);
            }
            // Any point on the shorter great-circle arc differs componentwise from
            // the linear chord by at most (1 / cos(theta/2) - 1).
            let cos_half = ((1.0 + cos_theta) * 0.5).sqrt();
            let bulge = (cos_half.recip() - 1.0) + PADDING;
            let lower = [
                (av[0].min(bv[0]) - bulge).max(-1.0),
                (av[1].min(bv[1]) - bulge).max(-1.0),
                (av[2].min(bv[2]) - bulge).max(-1.0),
            ];
            let upper = [
                (av[0].max(bv[0]) + bulge).min(1.0),
                (av[1].max(bv[1]) + bulge).min(1.0),
                (av[2].max(bv[2]) + bulge).min(1.0),
            ];
            Rectangle::from_corners(lower, upper)
        }
        fn push_path(points: &[Point], close: bool, entries: &mut Vec<SegmentEntry>) {
            for pair in points.windows(2) {
                if pair[0] != pair[1] {
                    entries.push(GeomWithData::new(
                        arc_rect(pair[0], pair[1]),
                        (pair[0], pair[1]),
                    ));
                }
            }
            if close
                && let (Some(&last), Some(&first)) = (points.last(), points.first())
                && last != first
            {
                entries.push(GeomWithData::new(arc_rect(last, first), (last, first)));
            }
        }
        fn collect_geom(g: &Geometry, entries: &mut Vec<SegmentEntry>) {
            match g {
                Geometry::Point(_) => {}
                Geometry::LineString(pts) => push_path(pts, false, entries),
                Geometry::Polygon(p) => {
                    push_path(&p.exterior, true, entries);
                    for h in &p.interiors {
                        push_path(h, true, entries);
                    }
                }
                Geometry::MultiPolygon(ps) => {
                    for p in ps {
                        push_path(&p.exterior, true, entries);
                        for h in &p.interiors {
                            push_path(h, true, entries);
                        }
                    }
                }
                Geometry::Collection(items) => {
                    for item in items {
                        collect_geom(item, entries);
                    }
                }
            }
        }
        for g in geometries {
            check()?;
            collect_geom(g, &mut entries);
        }
        let padding = (meters / EARTH_RADIUS).min(2.0) + PADDING;
        Ok(Self {
            segments: RTree::bulk_load(entries),
            side,
            threshold: Length::new::<meter>(meters),
            padding,
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.segments.size() == 0
    }

    pub(crate) fn matches(
        &self,
        candidate: &Geometry,
        check: &impl Fn() -> Result<(), String>,
    ) -> regol::Result<bool> {
        let Some(p) = candidate.centroid() else {
            return Ok(false);
        };
        let pv = unit_vector(p);
        let search = AABB::from_corners(pv.map(|v| v - self.padding), pv.map(|v| v + self.padding));
        let gp = Geometry::Point(p);
        let mut best: Option<(f64, (Point, Point))> = None;
        for entry in self.segments.locate_in_envelope_intersecting(search) {
            check().map_err(std::io::Error::other)?;
            let (a, b) = entry.data;
            let seg = Geometry::LineString(vec![a, b]);
            if let Some(d) = gp.distance(&seg)
                && d <= self.threshold
            {
                let dm = d.get::<meter>();
                if best.is_none_or(|(prev, _)| dm < prev) {
                    best = Some((dm, (a, b)));
                }
            }
        }
        let Some((_, (a, b))) = best else {
            return Ok(false);
        };
        // On a right-handed unit sphere, (A × B) / |A × B| · P = sin(signed cross-track angle):
        // negative strictly right of A -> B, positive strictly left of A -> B.
        let normal = cross(unit_vector(a), unit_vector(b));
        let normal_len = dot(normal, normal).sqrt();
        if normal_len == 0.0 {
            return Ok(false);
        }
        let signed_sin = dot(normal, pv) / normal_len;
        const EPS: f64 = 1e-12;
        Ok(match self.side {
            Side::Right => signed_sin < -EPS,
            Side::Left => signed_sin > EPS,
        })
    }
}

pub(crate) fn catchment_bounds<S: Source>(
    members: &[Feature<'_, S>],
    pad_m: f64,
    check: &impl Fn() -> Result<(), String>,
) -> Result<Option<Bounds>, String> {
    if members.is_empty() {
        return Ok(None);
    }
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    for &f in members {
        check()?;
        let b = f.bounds().map_err(|e| e.to_string())?;
        min_x = min_x.min(b.min.x);
        min_y = min_y.min(b.min.y);
        max_x = max_x.max(b.max.x);
        max_y = max_y.max(b.max.y);
    }
    let raw = Bounds {
        min: Point { x: min_x, y: min_y },
        max: Point { x: max_x, y: max_y },
    };
    if pad_m == 0.0 {
        return Ok(Some(raw));
    }
    let sw = raw.min.lon_lat();
    let ne = raw.max.lon_lat();
    let dlat = (pad_m / EARTH_RADIUS).to_degrees();
    let south = (sw.latitude.get::<degree>() - dlat).max(-MAX_MERCATOR_LAT_DEG);
    let north = (ne.latitude.get::<degree>() + dlat).min(MAX_MERCATOR_LAT_DEG);
    let max_lat_cos = south.abs().max(north.abs()).to_radians().cos().max(1e-3);
    let dlon = (pad_m / (EARTH_RADIUS * max_lat_cos)).to_degrees();
    let west = (sw.longitude.get::<degree>() - dlon).max(-180.0);
    let east = (ne.longitude.get::<degree>() + dlon).min(180.0);
    let padded = crate::geometry::project_box([west, south, east, north])?;
    let bounds = Bounds {
        min: Point {
            x: padded.min.x.min(raw.min.x),
            y: padded.min.y.min(raw.min.y),
        },
        max: Point {
            x: padded.max.x.max(raw.max.x),
            y: padded.max.y.max(raw.max.y),
        },
    };
    Ok(Some(bounds))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(lon: f64, lat: f64) -> Point {
        LonLat {
            longitude: Longitude::new::<degree>(lon).unwrap(),
            latitude: Latitude::new::<degree>(lat).unwrap(),
        }
        .project()
    }

    #[test]
    fn bearing_range_handles_full_circle_and_sub_ulp_wrap() {
        for az in [0.0, 45.0, 180.0, 270.0, 359.999, -1e-17] {
            assert!(bearing_in_range(az, 0.0, 360.0), "az={az}");
        }
        assert!(bearing_in_range(-1e-17, 0.0, 90.0));
        assert!(bearing_in_range(0.0, 180.0, 360.0));
        assert!(!bearing_in_range(90.0, 180.0, 360.0));
        assert!(bearing_in_range(350.0, 315.0, 45.0));
        assert!(bearing_in_range(10.0, 315.0, 45.0));
        assert!(!bearing_in_range(180.0, 315.0, 45.0));

        assert_eq!(bearing_span_deg(0.0, 360.0), 360.0);
        let full = wedge_polygon(pt(7.42, 43.73), 100.0, [0.0, 360.0]).unwrap();
        assert!(matches!(full, Geometry::Polygon(_)));
        assert!(full.area().get::<regol::units::area::square_meter>() > 25_000.0);

        let ray = wedge_polygon(pt(7.42, 43.73), 100.0, [90.0, 90.0]).unwrap();
        assert!(matches!(ray, Geometry::LineString(_)));
    }

    #[test]
    fn side_of_way_detects_short_segments_and_long_great_circle_arcs() {
        // 5 m northbound segment (~0.000045 deg lat) with points 3 m right/left (~0.000027 deg lon).
        // Unnormalized (A x B) . P would be ~3.7e-13 < 1e-12 and falsely drop both sides.
        let short_way = Geometry::LineString(vec![pt(0.0, 0.0), pt(0.0, 0.000045)]);
        let right_idx = SideOfWayIndex::from_geometries(
            std::slice::from_ref(&short_way),
            Side::Right,
            20.0,
            &|| Ok(()),
        )
        .unwrap();
        let left_idx = SideOfWayIndex::from_geometries(
            std::slice::from_ref(&short_way),
            Side::Left,
            20.0,
            &|| Ok(()),
        )
        .unwrap();
        let right_pt = Geometry::Point(pt(0.000027, 0.000022));
        let left_pt = Geometry::Point(pt(-0.000027, 0.000022));
        assert!(right_idx.matches(&right_pt, &|| Ok(())).unwrap());
        assert!(!right_idx.matches(&left_pt, &|| Ok(())).unwrap());
        assert!(left_idx.matches(&left_pt, &|| Ok(())).unwrap());
        assert!(!left_idx.matches(&right_pt, &|| Ok(())).unwrap());
        assert!(
            right_idx
                .matches(&right_pt, &|| Err("cancelled".into()))
                .is_err()
        );

        // Long high-latitude great-circle segment whose midpoint bulges north of the chord AABB.
        let long_arc = Geometry::LineString(vec![pt(-10.0, 60.0), pt(10.0, 60.0)]);
        let mid_lat = (60_f64.to_radians().tan() / 10_f64.to_radians().cos())
            .atan()
            .to_degrees();
        let north_of_mid = Geometry::Point(pt(0.0, mid_lat + 0.0002));
        let south_of_mid = Geometry::Point(pt(0.0, mid_lat - 0.0002));
        let left_arc = SideOfWayIndex::from_geometries(
            std::slice::from_ref(&long_arc),
            Side::Left,
            50.0,
            &|| Ok(()),
        )
        .unwrap();
        let right_arc = SideOfWayIndex::from_geometries(
            std::slice::from_ref(&long_arc),
            Side::Right,
            50.0,
            &|| Ok(()),
        )
        .unwrap();
        assert!(left_arc.matches(&north_of_mid, &|| Ok(())).unwrap());
        assert!(!left_arc.matches(&south_of_mid, &|| Ok(())).unwrap());
        assert!(right_arc.matches(&south_of_mid, &|| Ok(())).unwrap());
        assert!(!right_arc.matches(&north_of_mid, &|| Ok(())).unwrap());
    }
}
