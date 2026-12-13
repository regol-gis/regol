pub(crate) mod directional;
mod distance;
use crate::{MAX_VERTICES, geometry, usable_geometry, with_geometry_reads};
use directional::{ClearConeIndex, RelativeBearingIndex, Side, SideOfWayIndex};
use distance::DistanceIndex;
use regol::units::{Length, length::meter};
use regol::{
    Bounds, Feature, FeatureId, Geometry, PreparedGeometry, SpatialFilter, SpatialPredicate,
    source::Source,
};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};
use std::collections::HashSet;

type IndexedFilter = GeomWithData<Rectangle<[f64; 2]>, SpatialFilter>;

pub(crate) enum SpatialOp {
    Standard(SpatialPredicate),
    ClearCone { meters: f64, bearing: [f64; 2] },
    SideOfWay { side: Side, meters: f64 },
    WithinBounds { pad_meters: f64 },
}

pub(crate) struct SpatialSpec {
    pub(crate) op: SpatialOp,
    pub(crate) min_distance: Option<Length>,
    pub(crate) bearing: Option<[f64; 2]>,
    pub(crate) min_count: usize,
}

pub(crate) enum Matcher {
    Never,
    Goql(regol::Query),
    Condition(crate::overpass::Condition),
    Bounds(Bounds),
    Single(SpatialFilter),
    SingleAnnulus {
        max: SpatialFilter,
        min: SpatialFilter,
    },
    Distance(DistanceIndex),
    ClearCone(ClearConeIndex),
    RelativeBearing(RelativeBearingIndex),
    SideOfWay(SideOfWayIndex),
    Overpass(crate::overpass::SpatialMatcher),
    Any {
        filters: RTree<IndexedFilter>,
        predicate: SpatialPredicate,
        disjoint: bool,
        min_count: usize,
    },
}

fn corners(b: Bounds) -> ([f64; 2], [f64; 2]) {
    (
        [b.min.x.into(), b.min.y.into()],
        [b.max.x.into(), b.max.y.into()],
    )
}

pub(crate) fn predicate(
    name: &str,
    meters: Option<f64>,
    min_meters: Option<f64>,
    bearing: Option<[f64; 2]>,
    min_count: Option<usize>,
) -> Result<SpatialSpec, String> {
    use SpatialPredicate::*;
    let bearing = bearing.map(directional::validate_bearing).transpose()?;
    if name == "clear_cone" {
        let meters = meters
            .filter(|m| m.is_finite() && *m > 0.0)
            .ok_or("clear_cone requires a positive distance in metres.")?;
        let bearing =
            bearing.ok_or("clear_cone requires a bearing range, e.g. bearing: 220..290.")?;
        if min_meters.is_some() {
            return Err("clear_cone does not take a minimum distance.".into());
        }
        if min_count.is_some_and(|n| n != 1) {
            return Err("clear_cone does not take a minimum match count.".into());
        }
        return Ok(SpatialSpec {
            op: SpatialOp::ClearCone { meters, bearing },
            min_distance: None,
            bearing: None,
            min_count: 1,
        });
    }
    if matches!(name, "to_right_of" | "to_left_of") {
        let meters = meters
            .filter(|m| m.is_finite() && *m >= 0.0)
            .ok_or_else(|| format!("{name} requires a nonnegative distance in metres."))?;
        if min_meters.is_some() || bearing.is_some() || min_count.is_some_and(|n| n != 1) {
            return Err(format!(
                "{name} accepts only a reference way set and a distance in metres."
            ));
        }
        return Ok(SpatialSpec {
            op: SpatialOp::SideOfWay {
                side: if name == "to_right_of" {
                    Side::Right
                } else {
                    Side::Left
                },
                meters,
            },
            min_distance: None,
            bearing: None,
            min_count: 1,
        });
    }
    if name == "within_bounds" {
        let pad_meters = match meters {
            None => 0.0,
            Some(m) if m.is_finite() && m >= 0.0 => m,
            Some(_) => return Err("Enter a finite, nonnegative padding in metres.".into()),
        };
        if min_meters.is_some() || bearing.is_some() || min_count.is_some_and(|n| n != 1) {
            return Err("within_bounds accepts only a reference set and optional padding.".into());
        }
        return Ok(SpatialSpec {
            op: SpatialOp::WithinBounds { pad_meters },
            min_distance: None,
            bearing: None,
            min_count: 1,
        });
    }
    let predicate = match name {
        "intersects" => Intersects,
        "within" => Within,
        "contains" => Contains,
        "covered_by" => CoveredBy,
        "touches" => Touches,
        "overlaps" => Overlaps,
        "crosses" => Crosses,
        "disjoint" => Disjoint,
        "within_distance" => WithinDistance(Length::new::<meter>(
            meters
                .filter(|m| m.is_finite() && *m >= 0.0)
                .ok_or("Enter a finite, nonnegative distance in metres.")?,
        )),
        _ => return Err(format!("Unknown spatial relationship {name}.")),
    };
    let min_count = match min_count {
        None => 1,
        Some(0) => return Err("Minimum match count must be a positive integer.".into()),
        Some(n) if predicate == Disjoint && n > 1 => {
            return Err("disjoint does not take a minimum match count.".into());
        }
        Some(n) => n,
    };
    if bearing.is_some() && !matches!(predicate, WithinDistance(_)) {
        return Err(
            "A bearing range is only supported with within_distance and clear_cone.".into(),
        );
    }
    let min_distance = match min_meters {
        None => None,
        Some(_) if !matches!(predicate, WithinDistance(_)) => {
            return Err("A minimum distance range is only supported with within_distance.".into());
        }
        Some(min) => {
            let max = meters.unwrap_or(0.0);
            if !min.is_finite() || min < 0.0 {
                return Err("Enter a finite, nonnegative minimum distance in metres.".into());
            }
            if min > max {
                return Err("Minimum distance cannot exceed maximum distance.".into());
            }
            (min > 0.0).then(|| Length::new::<meter>(min))
        }
    };
    Ok(SpatialSpec {
        op: SpatialOp::Standard(predicate),
        min_distance,
        bearing,
        min_count,
    })
}

pub(crate) fn assembled<'g, S: Source>(
    f: Feature<'_, S>,
    geometry: &'g mut Option<Geometry>,
) -> regol::Result<&'g Geometry> {
    if geometry.is_none() {
        *geometry = Some(f.geometry()?);
    }
    Ok(geometry.as_ref().unwrap())
}

impl Matcher {
    pub(crate) fn from_geometry(spec: SpatialSpec, geometry: &Geometry) -> Result<Self, String> {
        match spec.op {
            SpatialOp::ClearCone { meters, bearing } => {
                ClearConeIndex::from_geometries(vec![geometry.clone()], meters, bearing, &|| Ok(()))
                    .map(Self::ClearCone)
            }
            SpatialOp::SideOfWay { side, meters } => {
                let idx = SideOfWayIndex::from_geometries(
                    std::slice::from_ref(geometry),
                    side,
                    meters,
                    &|| Ok(()),
                )?;
                Ok(if idx.is_empty() {
                    Self::Never
                } else {
                    Self::SideOfWay(idx)
                })
            }
            SpatialOp::WithinBounds { .. } => {
                Err("within_bounds requires a named set of OSM features.".into())
            }
            SpatialOp::Standard(predicate) => {
                if spec.min_count > 1 && predicate != SpatialPredicate::Disjoint {
                    return Ok(Self::Never);
                }
                if let SpatialPredicate::WithinDistance(threshold) = predicate
                    && spec.bearing.is_some()
                {
                    return DistanceIndex::with_options(
                        vec![geometry.clone()],
                        threshold,
                        spec.min_distance,
                        spec.bearing,
                        spec.min_count,
                        &|| Ok(()),
                    )
                    .map(Self::Distance);
                }
                if let Some(min_distance) = spec.min_distance {
                    let max = SpatialFilter::new(predicate, geometry).map_err(|e| e.to_string())?;
                    let min = SpatialFilter::new(
                        SpatialPredicate::WithinDistance(min_distance),
                        geometry,
                    )
                    .map_err(|e| e.to_string())?;
                    return Ok(Self::SingleAnnulus { max, min });
                }
                SpatialFilter::new(predicate, geometry)
                    .map(Self::Single)
                    .map_err(|e| e.to_string())
            }
        }
    }

    pub(crate) fn from_set<S: Source>(
        spec: SpatialSpec,
        members: &[Feature<'_, S>],
        skipped: &mut HashSet<FeatureId>,
        mut observe: impl FnMut(&Geometry),
        vertices: &mut usize,
        check: &impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        match spec.op {
            SpatialOp::WithinBounds { pad_meters } => {
                match directional::catchment_bounds(members, pad_meters, check)? {
                    Some(b) => Ok(Self::Bounds(b)),
                    None => Ok(Self::Never),
                }
            }
            SpatialOp::ClearCone { meters, bearing } => {
                let mut geometries = Vec::with_capacity(members.len());
                for &feature in members {
                    check()?;
                    let Some(g) = usable_geometry(
                        feature.id(),
                        with_geometry_reads(feature, |f| f.geometry()),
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
                    observe(&g);
                    geometries.push(g);
                }
                ClearConeIndex::from_geometries(geometries, meters, bearing, check)
                    .map(Self::ClearCone)
            }
            SpatialOp::SideOfWay { side, meters } => {
                let mut geometries = Vec::with_capacity(members.len());
                for &feature in members {
                    check()?;
                    let Some(g) = usable_geometry(
                        feature.id(),
                        with_geometry_reads(feature, |f| f.geometry()),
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
                    observe(&g);
                    geometries.push(g);
                }
                let idx = SideOfWayIndex::from_geometries(&geometries, side, meters, check)?;
                Ok(if idx.is_empty() {
                    Self::Never
                } else {
                    Self::SideOfWay(idx)
                })
            }
            SpatialOp::Standard(predicate) => {
                let mut distance = Vec::new();
                let mut filters = Vec::new();
                let disjoint = predicate == SpatialPredicate::Disjoint;
                let indexed = if disjoint {
                    SpatialPredicate::Intersects
                } else {
                    predicate
                };
                for &feature in members {
                    check()?;
                    let Some(g) = usable_geometry(
                        feature.id(),
                        with_geometry_reads(feature, |f| f.geometry()),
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
                    if !matches!(predicate, SpatialPredicate::WithinDistance(_)) {
                        let Some(filter) = usable_geometry(
                            feature.id(),
                            SpatialFilter::new(indexed, &g),
                            skipped,
                        )?
                        else {
                            continue;
                        };
                        if let Some(bounds) = filter.candidate_bounds() {
                            let (min, max) = corners(bounds);
                            filters
                                .push(GeomWithData::new(Rectangle::from_corners(min, max), filter));
                        }
                    }
                    observe(&g);
                    if matches!(predicate, SpatialPredicate::WithinDistance(_)) {
                        distance.push(g);
                    }
                }
                if let SpatialPredicate::WithinDistance(threshold) = predicate {
                    if distance.len() < spec.min_count {
                        return Ok(Self::Never);
                    }
                    return match distance.as_slice() {
                        [] => Ok(Self::Never),
                        [only] if spec.bearing.is_none() => Self::from_geometry(spec, only),
                        _ => DistanceIndex::with_options(
                            distance,
                            threshold,
                            spec.min_distance,
                            spec.bearing,
                            spec.min_count,
                            check,
                        )
                        .map(Self::Distance),
                    };
                }
                if !disjoint && filters.len() < spec.min_count {
                    return Ok(Self::Never);
                }
                Ok(Self::Any {
                    filters: RTree::bulk_load(filters),
                    predicate: indexed,
                    disjoint,
                    min_count: spec.min_count,
                })
            }
        }
    }

    pub(crate) fn matches<S: Source>(
        &self,
        feature: Feature<'_, S>,
        geometry: &mut Option<Geometry>,
        check: &impl Fn() -> Result<(), String>,
    ) -> regol::Result<bool> {
        match self {
            Self::Never => Ok(false),
            Self::Goql(query) => query.matches(feature),
            Self::Condition(condition) => condition.matches(feature, geometry),
            Self::Bounds(bounds) => Ok(bounds.intersects(feature.bounds()?)),
            Self::Distance(index) => index.matches(assembled(feature, geometry)?, check),
            Self::ClearCone(index) => index.matches(assembled(feature, geometry)?, check),
            Self::RelativeBearing(index) => index.matches(assembled(feature, geometry)?),
            Self::SideOfWay(index) => index.matches(assembled(feature, geometry)?, check),
            Self::Overpass(filter) => filter.matches(feature, check),
            Self::Single(filter) => {
                if let Some(b) = filter.candidate_bounds()
                    && !b.intersects(feature.bounds()?)
                {
                    return Ok(false);
                }
                filter.matches_geometry(assembled(feature, geometry)?)
            }
            Self::SingleAnnulus { max, min } => {
                if let Some(b) = max.candidate_bounds()
                    && !b.intersects(feature.bounds()?)
                {
                    return Ok(false);
                }
                let g = assembled(feature, geometry)?;
                if min.matches_geometry(g)? {
                    return Ok(false);
                }
                max.matches_geometry(g)
            }
            Self::Any {
                filters,
                predicate,
                disjoint,
                min_count,
            } => {
                let (min, max) = corners(feature.bounds()?);
                let mut hits = 0usize;
                let mut prepared: Option<PreparedGeometry> = None;
                for reference in
                    filters.locate_in_envelope_intersecting(AABB::from_corners(min, max))
                {
                    check().map_err(std::io::Error::other)?;
                    let candidate = match &prepared {
                        Some(p) => p,
                        None => {
                            let p =
                                PreparedGeometry::new(*predicate, assembled(feature, geometry)?)?;
                            prepared.insert(p)
                        }
                    };
                    if reference.data.matches_prepared(candidate)? {
                        if *disjoint {
                            return Ok(false);
                        }
                        hits += 1;
                        if hits >= *min_count {
                            return Ok(true);
                        }
                    }
                }
                Ok(*disjoint)
            }
        }
    }
}
