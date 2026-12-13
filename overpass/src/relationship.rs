mod distance;
use crate::{MAX_VERTICES, geometry, usable_geometry, with_geometry_reads};
use distance::DistanceIndex;
use regol::units::{Length, length::meter};
use regol::{
    Bounds, Feature, FeatureId, Geometry, SpatialFilter, SpatialPredicate, source::Source,
};
use rstar::{
    AABB, RTree,
    primitives::{GeomWithData, Rectangle},
};
use std::collections::HashSet;

type IndexedFilter = GeomWithData<Rectangle<[f64; 2]>, SpatialFilter>;

pub(crate) struct SpatialSpec {
    pub(crate) predicate: SpatialPredicate,
    pub(crate) min_distance: Option<Length>,
    pub(crate) min_count: usize,
}

pub(crate) enum Matcher {
    Never,
    Goql(regol::Query),
    Condition(crate::overpass::Condition),
    Single(SpatialFilter),
    SingleAnnulus {
        max: SpatialFilter,
        min: SpatialFilter,
    },
    Distance(DistanceIndex),
    Overpass(crate::overpass::SpatialMatcher),
    Any {
        filters: RTree<IndexedFilter>,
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
    min_count: Option<usize>,
) -> Result<SpatialSpec, String> {
    use SpatialPredicate::*;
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
        predicate,
        min_distance,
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
        if spec.min_count > 1 && spec.predicate != SpatialPredicate::Disjoint {
            return Ok(Self::Never);
        }
        if let Some(min_distance) = spec.min_distance {
            let max = SpatialFilter::new(spec.predicate, geometry).map_err(|e| e.to_string())?;
            let min = SpatialFilter::new(SpatialPredicate::WithinDistance(min_distance), geometry)
                .map_err(|e| e.to_string())?;
            return Ok(Self::SingleAnnulus { max, min });
        }
        SpatialFilter::new(spec.predicate, geometry)
            .map(Self::Single)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn from_set<S: Source>(
        spec: SpatialSpec,
        members: &[Feature<'_, S>],
        skipped: &mut HashSet<FeatureId>,
        mut observe: impl FnMut(&Geometry),
        vertices: &mut usize,
        check: &impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        let predicate = spec.predicate;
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
                let Some(filter) =
                    usable_geometry(feature.id(), SpatialFilter::new(indexed, &g), skipped)?
                else {
                    continue;
                };
                if let Some(bounds) = filter.candidate_bounds() {
                    let (min, max) = corners(bounds);
                    filters.push(GeomWithData::new(Rectangle::from_corners(min, max), filter));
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
                [only] => Self::from_geometry(spec, only),
                _ => DistanceIndex::with_options(
                    distance,
                    threshold,
                    spec.min_distance,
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
            disjoint,
            min_count: spec.min_count,
        })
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
            Self::Distance(index) => index.matches(assembled(feature, geometry)?),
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
                disjoint,
                min_count,
            } => {
                let (min, max) = corners(feature.bounds()?);
                let mut hits = 0usize;
                for reference in
                    filters.locate_in_envelope_intersecting(AABB::from_corners(min, max))
                {
                    if reference
                        .data
                        .matches_geometry(assembled(feature, geometry)?)?
                    {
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
