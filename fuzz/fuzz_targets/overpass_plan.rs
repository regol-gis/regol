#![no_main]
use arbitrary::Unstructured;
use libfuzzer_sys::fuzz_target;
use regol_overpass::Request;
use serde_json::{Value, json};

mod overpass_support;
use overpass_support::{
    GEOGRAPHY, MONACO, MONACO_WINDOW, collect_parallel, collect_serial, is_step_limit,
};

fn pick_float(u: &mut Unstructured<'_>) -> arbitrary::Result<f64> {
    match u.int_in_range(0..=11)? {
        0 => Ok(0.0),
        1 => Ok(-0.0),
        2 => Ok(360.0),
        3 => Ok(180.0),
        4 => Ok(-1.0),
        5 => Ok(361.0),
        6 => Ok(1e-12),
        7 => Ok(50.0),
        8 => Ok(200.0),
        9 => Ok(5000.0),
        10 => Ok(1e9),
        _ => {
            let v = f64::from(u.int_in_range(-3600..=3600)?) / 10.0;
            Ok(v)
        }
    }
}

fn pick_bearing(u: &mut Unstructured<'_>) -> arbitrary::Result<[f64; 2]> {
    Ok([pick_float(u)?, pick_float(u)?])
}

fn pick_source(u: &mut Unstructured<'_>, prior: &[String]) -> arbitrary::Result<String> {
    if !prior.is_empty() && u.ratio(1, 3)? {
        let idx = u.int_in_range(0..=prior.len() - 1)?;
        return Ok(format!("${}", prior[idx]));
    }
    let choices = [
        "n[highway=bus_stop]",
        "n[amenity=cafe]",
        "n[amenity=bench]",
        "na[amenity=cafe]",
        "w[highway]",
        "w[highway][oneway=yes]",
        "a[building]",
        "a[leisure=park,garden]",
        "na[tourism=museum]",
        "nwa[name|brand~=\"monaco\"]",
        "*",
    ];
    let idx = u.int_in_range(0..=choices.len() - 1)?;
    Ok(choices[idx].into())
}

fn pick_ref(u: &mut Unstructured<'_>, prior: &[String]) -> arbitrary::Result<String> {
    if prior.is_empty() || u.ratio(1, 4)? {
        Ok("geometry".into())
    } else {
        let idx = u.int_in_range(0..=prior.len() - 1)?;
        Ok(prior[idx].clone())
    }
}

fn pick_condition(u: &mut Unstructured<'_>) -> arbitrary::Result<String> {
    let choices = [
        "bbox_diag() >= 50 && length() >= 100",
        "straightness() >= 0.9 || compactness() >= 0.7",
        "total_turn_deg() >= 90 && bearing() >= 0 && bearing() < 360",
        "vertex_count() >= 2 && area() >= 0 && perimeter() >= 0",
        "is_number(straightness()) && !is_number(compactness())",
        "t[name] != \"\" && length() > 0",
        "bearing() == 0 || bearing() != bearing()",
        "length() >",
    ];
    let idx = u.int_in_range(0..=choices.len() - 1)?;
    Ok(choices[idx].into())
}

fn build_filter(u: &mut Unstructured<'_>, prior: &[String]) -> arbitrary::Result<Value> {
    match u.int_in_range(0..=5)? {
        0 => {
            let predicates = [
                "within_distance",
                "intersects",
                "within",
                "contains",
                "covered_by",
                "touches",
                "overlaps",
                "crosses",
                "disjoint",
                "clear_cone",
                "to_right_of",
                "to_left_of",
                "within_bounds",
                "unknown_pred",
            ];
            let pred = predicates[u.int_in_range(0..=predicates.len() - 1)?];
            let reference = pick_ref(u, prior)?;
            let mut obj = serde_json::Map::new();
            obj.insert("predicate".into(), json!(pred));
            obj.insert("reference".into(), json!(reference));
            if u.ratio(3, 4)? {
                obj.insert("meters".into(), json!(pick_float(u)?));
            }
            if u.ratio(1, 3)? {
                obj.insert("minMeters".into(), json!(pick_float(u)?));
            }
            if u.ratio(1, 2)? {
                obj.insert("bearing".into(), json!(pick_bearing(u)?));
            }
            if u.ratio(1, 3)? {
                let mc: usize = match u.int_in_range(0..=4)? {
                    0 => 0,
                    1 => 1,
                    2 => 2,
                    3 => 10,
                    _ => usize::MAX,
                };
                obj.insert("minCount".into(), json!(mc));
            }
            Ok(Value::Object(obj))
        }
        1 => {
            let anchor = pick_ref(u, prior)?;
            let target = pick_ref(u, prior)?;
            let mut obj = serde_json::Map::new();
            obj.insert("anchor".into(), json!(anchor));
            obj.insert("target".into(), json!(target));
            obj.insert("bearing".into(), json!(pick_bearing(u)?));
            if u.ratio(1, 2)? {
                obj.insert("maxDistance".into(), json!(pick_float(u)?));
            }
            Ok(Value::Object(obj))
        }
        2 => Ok(json!({"condition": pick_condition(u)?})),
        3 => Ok(json!({"selector": pick_source(u, &[])?})),
        4 => {
            // Invalid / NaN-like edge strings in numeric fields
            Ok(json!({
                "predicate": "within_distance",
                "reference": pick_ref(u, prior)?,
                "meters": pick_float(u)?,
                "minMeters": pick_float(u)?,
            }))
        }
        _ => Ok(json!({
            "predicate": "within_bounds",
            "reference": pick_ref(u, prior)?,
            "meters": pick_float(u)?,
        })),
    }
}

fn build_plan(u: &mut Unstructured<'_>) -> arbitrary::Result<(Value, bool)> {
    let use_monaco = u.arbitrary::<bool>()?;
    let n_sets = u.int_in_range(1..=4)?;
    let mut sets = Vec::with_capacity(n_sets);
    let mut prior: Vec<String> = Vec::new();
    for i in 0..n_sets {
        let name = format!("s{i}");
        let n_filters = u.int_in_range(0..=3)?;
        let mut filters = Vec::with_capacity(n_filters);
        for _ in 0..n_filters {
            filters.push(build_filter(u, &prior)?);
        }
        let set = if prior.len() >= 2 && u.ratio(1, 5)? {
            let a = &prior[u.int_in_range(0..=prior.len() - 1)?];
            let b = &prior[u.int_in_range(0..=prior.len() - 1)?];
            if u.arbitrary::<bool>()? {
                json!({"name": name, "source": "", "union": [a, b], "filters": filters})
            } else {
                json!({"name": name, "source": "", "difference": [a, b], "filters": filters})
            }
        } else {
            let source = pick_source(u, &prior)?;
            json!({"name": name, "source": source, "filters": filters})
        };
        sets.push(set);
        prior.push(name);
    }
    let output = match u.int_in_range(0..=2)? {
        0 => "geom",
        1 => "center",
        _ => "count",
    };
    let geometry = match u.int_in_range(0..=2)? {
        0 => Some(json!({"type": "Point", "coordinates": [7.4246, 43.7384]})),
        1 => Some(json!({
            "type": "LineString",
            "coordinates": [[7.415, 43.73], [7.43, 43.74]]
        })),
        _ => None,
    };
    let mut plan = serde_json::Map::new();
    if use_monaco {
        plan.insert("windows".into(), json!([MONACO_WINDOW]));
    }
    plan.insert("show".into(), json!([prior.last().unwrap()]));
    plan.insert("output".into(), json!(output));
    plan.insert("sets".into(), Value::Array(sets));
    if let Some(geom) = geometry {
        plan.insert("geometry".into(), geom);
    }
    Ok((Value::Object(plan), use_monaco))
}

fuzz_target!(|data: &[u8]| {
    let mut u = Unstructured::new(data);
    let Ok((plan, use_monaco)) = build_plan(&mut u) else {
        return;
    };
    let Ok(req_s) = serde_json::from_value::<Request>(plan.clone()) else {
        return;
    };
    let lib = if use_monaco { &*MONACO } else { &*GEOGRAPHY };
    let serial = collect_serial(lib, req_s, 25_000);
    if matches!(&serial, Err(e) if is_step_limit(e)) {
        return;
    }
    let Ok(req_p) = serde_json::from_value::<Request>(plan) else {
        unreachable!("Request deserialization must be deterministic");
    };
    let parallel = collect_parallel(lib, req_p, 100_000);
    match (&serial, &parallel) {
        (Ok(s), Ok(p)) => assert_eq!(s, p, "overpass_plan serial/parallel mismatch"),
        (Err(e1), Err(e2)) if is_step_limit(e1) || is_step_limit(e2) => {}
        (Ok(_), Err(e)) | (Err(e), Ok(_)) if is_step_limit(e) => {}
        (Ok(_), Err(e)) => panic!("serial succeeded but parallel failed: {e}"),
        (Err(e), Ok(_)) => panic!("parallel succeeded but serial failed: {e}"),
        (Err(_), Err(_)) => {}
    }
});
