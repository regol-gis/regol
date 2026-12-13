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
    let lo = lo.rem_euclid(360.0);
    let hi = hi.rem_euclid(360.0);
    if lo <= hi { hi - lo } else { (360.0 - lo) + hi }
}

pub(crate) fn wedge_polygon(origin: Point, radius_m: f64, [lo, hi]: [f64; 2]) -> Option<Geometry> {
    if radius_m <= 0.0 {
        return Some(Geometry::Point(origin));
    }
    let span = bearing_span_deg(lo, hi);
    let steps = ((span / 15.0).ceil() as usize).clamp(2, 24);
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

    pub(crate) fn matches(&self, candidate: &Geometry) -> regol::Result<bool> {
        let Some(origin) = candidate.centroid() else {
            return Ok(true);
        };
        let search = wedge_aabb(origin, self.meters, self.bearing);
        let threshold = Length::new::<meter>(self.meters);
        let mut wedge_filter: Option<SpatialFilter> = None;
        for entry in self.references.locate_in_envelope_intersecting(search) {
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
        let rel = (bt - ba).rem_euclid(360.0);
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
        fn push_path(points: &[Point], close: bool, entries: &mut Vec<SegmentEntry>) {
            for pair in points.windows(2) {
                if pair[0] != pair[1] {
                    let a = unit_vector(pair[0]);
                    let b = unit_vector(pair[1]);
                    entries.push(GeomWithData::new(
                        Rectangle::from_corners(a, b),
                        (pair[0], pair[1]),
                    ));
                }
            }
            if close
                && let (Some(&last), Some(&first)) = (points.last(), points.first())
                && last != first
            {
                entries.push(GeomWithData::new(
                    Rectangle::from_corners(unit_vector(last), unit_vector(first)),
                    (last, first),
                ));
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

    pub(crate) fn matches(&self, candidate: &Geometry) -> regol::Result<bool> {
        let Some(p) = candidate.centroid() else {
            return Ok(false);
        };
        let pv = unit_vector(p);
        let search = AABB::from_corners(pv.map(|v| v - self.padding), pv.map(|v| v + self.padding));
        let gp = Geometry::Point(p);
        let mut best: Option<(f64, (Point, Point))> = None;
        for entry in self.segments.locate_in_envelope_intersecting(search) {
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
        // On a right-handed unit sphere, (A × B) · P < 0 is strictly right of A -> B,
        // and (A × B) · P > 0 is strictly left of A -> B.
        let triple = dot(cross(unit_vector(a), unit_vector(b)), pv);
        const EPS: f64 = 1e-12;
        Ok(match self.side {
            Side::Right => triple < -EPS,
            Side::Left => triple > EPS,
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
    let sw = Point { x: min_x, y: min_y }.lon_lat();
    let ne = Point { x: max_x, y: max_y }.lon_lat();
    let dlat = (pad_m / EARTH_RADIUS).to_degrees();
    let south = (sw.latitude.get::<degree>() - dlat).max(-MAX_MERCATOR_LAT_DEG);
    let north = (ne.latitude.get::<degree>() + dlat).min(MAX_MERCATOR_LAT_DEG);
    let max_lat_cos = south.abs().max(north.abs()).to_radians().cos().max(1e-3);
    let dlon = (pad_m / (EARTH_RADIUS * max_lat_cos)).to_degrees();
    let west = (sw.longitude.get::<degree>() - dlon).max(-180.0);
    let east = (ne.longitude.get::<degree>() + dlon).min(180.0);
    let bounds = crate::geometry::project_box([west, south, east, north])?;
    Ok(Some(bounds))
}
