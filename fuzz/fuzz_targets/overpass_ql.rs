#![no_main]
use libfuzzer_sys::fuzz_target;
use regol_overpass::{Request, compile_request, compiler::compile_condition};
use serde_json::json;

mod overpass_support;
use overpass_support::{
    GEOGRAPHY, MONACO, MONACO_WINDOW, collect_parallel, collect_serial, is_step_limit,
};

fuzz_target!(|text: &str| {
    if text.len() > 4096 {
        return;
    }

    // 0. If input parses as a raw JSON Request, execute it directly (catches adversarial Plan JSON).
    if text.trim_start().starts_with('{')
        && let Ok(req_s) = serde_json::from_str::<Request>(text)
    {
        let serial = collect_serial(&GEOGRAPHY, req_s, 15_000);
        if let Ok(req_p) = serde_json::from_str::<Request>(text) {
            let parallel = collect_parallel(&GEOGRAPHY, req_p, 60_000);
            match (&serial, &parallel) {
                (Ok(s), Ok(p)) => assert_eq!(s, p, "raw JSON serial/parallel mismatch"),
                (Err(e1), Err(e2)) if is_step_limit(e1) || is_step_limit(e2) => {}
                (Ok(_), Err(e)) | (Err(e), Ok(_)) if is_step_limit(e) => {}
                (Ok(_), Err(e)) => panic!("raw JSON serial ok but parallel err: {e}"),
                (Err(e), Ok(_)) => panic!("raw JSON parallel ok but serial err: {e}"),
                (Err(_), Err(_)) => {}
            }
        }
    }

    // 1. Exercise standalone condition compiler + Plan Filter::Condition execution.
    if compile_condition(text).is_ok() {
        let plan = json!({
            "windows": [MONACO_WINDOW],
            "show": ["s"],
            "sets": [{
                "name": "s",
                "source": "nwa",
                "filters": [{"condition": text}]
            }]
        });
        if let Ok(req_s) = serde_json::from_value::<Request>(plan.clone()) {
            let serial = collect_serial(&GEOGRAPHY, req_s, 15_000);
            if let Ok(req_p) = serde_json::from_value::<Request>(plan) {
                let parallel = collect_parallel(&GEOGRAPHY, req_p, 60_000);
                if let (Ok(s), Ok(p)) = (&serial, &parallel) {
                    assert_eq!(s, p, "condition serial/parallel mismatch for: {text:?}");
                }
            }
        }
    }

    // 2. Exercise full Overpass QL compiler + serial/parallel execution on geography & Monaco.
    for (lib, viewport) in [
        (&*GEOGRAPHY, None),
        (&*MONACO, Some([MONACO_WINDOW].as_slice())),
    ] {
        let Ok(req_serial) = compile_request(text, viewport) else {
            continue;
        };
        let serial = collect_serial(lib, req_serial, 25_000);
        if matches!(&serial, Err(e) if is_step_limit(e)) {
            continue;
        }
        let Ok(req_parallel) = compile_request(text, viewport) else {
            unreachable!("compile_request must be deterministic");
        };
        let parallel = collect_parallel(lib, req_parallel, 100_000);
        match (&serial, &parallel) {
            (Ok(s), Ok(p)) => {
                assert_eq!(s, p, "overpass_ql serial/parallel mismatch for: {text:?}");
            }
            (Err(e1), Err(e2)) if is_step_limit(e1) || is_step_limit(e2) => {}
            (Ok(_), Err(e)) | (Err(e), Ok(_)) if is_step_limit(e) => {}
            (Ok(_), Err(e)) => panic!("serial succeeded but parallel failed ({e}) for: {text:?}"),
            (Err(e), Ok(_)) => panic!("parallel succeeded but serial failed ({e}) for: {text:?}"),
            (Err(_), Err(_)) => {}
        }
    }
});
