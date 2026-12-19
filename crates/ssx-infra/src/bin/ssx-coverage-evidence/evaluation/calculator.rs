use super::{
    Result, canonical, digest,
    materials::Materials,
    resources,
    scores::{self, Endpoint},
    status, string_set,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

pub(super) const GATES: &[&str] = &[
    "complete_eligible_membership",
    "candidate_complete_pool_permutation",
    "reference_A_ranking",
    "reference_B_ranking",
    "answer_R1_task_use",
    "answer_R2_task_use",
    "candidate_repeat_rotation_overlap",
    "exact_navigation_top1",
    "resource_and_terminal_guards",
];
const BANDS: [&str; 2] = ["research_le_40", "research_41_80"];
const INTENTS: [&str; 2] = ["evidence_seeking", "source_discovery"];
const REFERENCES: [&str; 2] = ["A", "B"];
const REVIEWERS: [&str; 2] = ["R1", "R2"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Inputs {
    pub(super) schema: String,
    pub(super) stage_kind: String,
    pub(super) source_stage_uuid: String,
    pub(super) packet_stage_uuid: String,
    pub(super) reference_grade_receipt_sha256: String,
    pub(super) answer_grade_receipt_sha256: String,
    pub(super) tasks: Vec<Value>,
    pub(super) navigation: Vec<Value>,
    pub(super) task_catalogs: Value,
    pub(super) reference_outputs: Value,
    pub(super) answer_outputs: Value,
    pub(super) selector: Value,
    pub(super) stability_orders: Value,
    pub(super) navigation_observations: Value,
    pub(super) resource_evidence: Value,
}

pub(super) struct Report {
    pub(super) metrics: Value,
    pub(super) receipt: Value,
}

fn task_ids(rows: &[Value], expected: usize) -> Result<Vec<&str>> {
    let ids = rows
        .iter()
        .map(|row| row["task_id"].as_str().filter(|id| !id.is_empty()))
        .collect::<Option<Vec<_>>>()
        .ok_or("frozen evaluation task identity missing")?;
    if ids.len() != expected || ids.iter().copied().collect::<BTreeSet<_>>().len() != expected {
        return Err("frozen evaluation task inventory mismatch".into());
    }
    Ok(ids)
}

fn pool_in_band(row: &Value) -> bool {
    let Some(cards) = string_set(&row["card_ids"]) else {
        return false;
    };
    match row["band"].as_str() {
        Some("research_le_40") => (1..=40).contains(&cards.len()),
        Some("research_41_80") => (41..=80).contains(&cards.len()),
        _ => false,
    }
}

fn complete_order(tasks: &[Value], ids: &[&str], orders: &Value) -> Option<bool> {
    if orders
        .as_object()?
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != ids.iter().copied().collect::<BTreeSet<_>>()
    {
        return None;
    }
    for (task, id) in tasks.iter().zip(ids) {
        let arms = orders[*id].as_object().filter(|values| {
            values.len() == 2 && values.contains_key("w0") && values.contains_key("candidate")
        })?;
        let cards = string_set(&task["card_ids"])?;
        if arms
            .values()
            .any(|order| string_set(order).as_ref() != Some(&cards))
        {
            return Some(false);
        }
    }
    Some(true)
}

fn top_ten(order: &Value) -> BTreeSet<&str> {
    order
        .as_array()
        .into_iter()
        .flatten()
        .take(10)
        .filter_map(Value::as_str)
        .collect()
}

fn stability(ids: &[&str], orders: &Value, variants: &Value, minimum: f64) -> Endpoint {
    if !variants.is_object() {
        return Endpoint::unknown("stability-orders-missing");
    }
    let mut cases = Vec::new();
    for id in ids {
        let base = &orders[*id];
        let watched = &variants[*id];
        if !base.is_object()
            || watched.as_object().is_none_or(|arms| {
                arms.len() != 2 || !arms.contains_key("w0") || !arms.contains_key("candidate")
            })
        {
            return Endpoint {
                passed: None,
                metrics: json!({"reason":"stability-task-missing","task_id":id}),
            };
        }
        let Some(pool) = string_set(&base["candidate"]).filter(|cards| !cards.is_empty()) else {
            return Endpoint {
                passed: None,
                metrics: json!({"reason":"stability-base-missing","task_id":id}),
            };
        };
        let mut comparisons = Vec::new();
        let mut passed = true;
        for arm in ["w0", "candidate"] {
            let actual = &watched[arm];
            if actual.as_object().is_none_or(|rows| {
                rows.len() != 3
                    || ["base", "repeat", "rotate"]
                        .iter()
                        .any(|name| !rows.contains_key(*name))
            }) {
                return Endpoint {
                    passed: None,
                    metrics: json!({"reason":"stability-variant-inventory","task_id":id}),
                };
            }
            if actual["base"] != base[arm] {
                return Endpoint {
                    passed: None,
                    metrics: json!({"reason":"stability-base-order-mismatch","task_id":id}),
                };
            }
            for variant in ["repeat", "rotate"] {
                if string_set(&actual[variant]).as_ref() != Some(&pool) {
                    return Endpoint {
                        passed: None,
                        metrics: json!({"reason":"stability-order-invalid","task_id":id}),
                    };
                }
                let overlap = top_ten(&actual["base"])
                    .intersection(&top_ten(&actual[variant]))
                    .count() as f64
                    / pool.len().min(10) as f64;
                comparisons.push(json!({"arm":arm,"variant":variant,"top10_overlap":overlap}));
                if arm == "candidate" {
                    passed &= overlap >= minimum;
                }
            }
        }
        cases.push(json!({"task_id":id,"comparisons":comparisons,"pass":passed}));
    }
    Endpoint {
        passed: Some(cases.iter().all(|case| case["pass"] == true)),
        metrics: json!({"cases":cases}),
    }
}

fn navigation(inputs: &Inputs, ids: &[&str]) -> Map<String, Value> {
    inputs
        .navigation
        .iter()
        .zip(ids)
        .map(|(row, id)| {
            let target = row["target_url"].as_str();
            let observed = &inputs.navigation_observations[*id];
            let acquired = observed["acquired_urls"].as_array();
            let top = observed["candidate_top1_url"].as_str();
            let ranked = inputs.selector["navigation_rank_one"][*id].as_bool();
            let result = target.zip(acquired).zip(top.zip(ranked)).and_then(
                |((target, acquired), (top, ranked))| {
                    acquired
                        .iter()
                        .any(|url| url == target)
                        .then_some(top == target && ranked)
                },
            );
            ((*id).into(), json!(result))
        })
        .collect()
}

fn catalogs_for(catalog: &Value, ids: &[&str]) -> Value {
    Value::Object(
        ids.iter()
            .filter_map(|id| catalog.get(*id).map(|value| ((*id).into(), value.clone())))
            .collect(),
    )
}

fn assay(
    answers: &Value,
    catalogs: &Value,
    ids: &[&str],
    minimum: i64,
    assessor: &str,
) -> Result<Endpoint> {
    if !answers.is_object() {
        return Ok(Endpoint::unknown("answer-output-unavailable"));
    }
    scores::task_use(
        &scores::filter_assessor(answers, assessor, ids),
        catalogs,
        ids,
        minimum,
        &[assessor],
    )
}

fn band_qualification(
    input: &Inputs,
    material: &Materials,
    diagnostic: bool,
    minimum: i64,
) -> Result<Value> {
    let quality = &material.protocol["quality"];
    let mut gates = Map::new();
    let mut groups = Map::new();
    for band in BANDS {
        let members = &material.companion["groups"][band][input.stage_kind.as_str()];
        let ids = members
            .as_array()
            .ok_or("registered band membership unavailable")?
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
            .ok_or("invalid band identity")?;
        let selected = ids
            .iter()
            .filter_map(|id| input.tasks.iter().find(|row| row["task_id"] == *id))
            .collect::<Vec<_>>();
        if ids.len() != 4
            || selected.len() != 4
            || selected.iter().any(|row| row["band"] != band)
            || INTENTS.iter().any(|intent| {
                selected
                    .iter()
                    .filter(|row| row["intent"] == *intent)
                    .count()
                    != 2
            })
        {
            for id in REFERENCES {
                gates.insert(format!("band_{band}_{id}_ranking"), Value::Null);
            }
            for id in REVIEWERS {
                gates.insert(format!("band_{band}_{id}_task_use"), Value::Null);
            }
            groups.insert(
                band.into(),
                json!({"status":"inconclusive","reason":"registered-band-membership-incomplete"}),
            );
            continue;
        }
        let mut band_gates = Map::new();
        let mut ranking = Map::new();
        let mut reviews = Map::new();
        for id in REFERENCES {
            let result = scores::ranking(
                id,
                &selected,
                &input.selector["research_orders"],
                &input.reference_outputs["cards"],
                quality,
                diagnostic,
            )?;
            band_gates.insert(format!("band_{band}_{id}_ranking"), json!(result.passed));
            ranking.insert(id.into(), result.metrics);
        }
        let catalogs = catalogs_for(&input.task_catalogs, &ids);
        for id in REVIEWERS {
            let result = assay(
                &input.answer_outputs["answers"],
                &catalogs,
                &ids,
                minimum,
                id,
            )?;
            band_gates.insert(format!("band_{band}_{id}_task_use"), json!(result.passed));
            reviews.insert(id.into(), result.metrics);
        }
        groups.insert(band.into(),json!({"status":status(&band_gates),"task_ids":ids,"ranking":ranking,"task_use":reviews}));
        gates.extend(band_gates);
    }
    Ok(json!({"status":status(&gates),"gates":gates,"groups":groups}))
}

pub(super) fn calculate(
    input: &Inputs,
    material: &Materials,
    input_pin: &str,
    use_companion: bool,
) -> Result<Report> {
    if input.schema != "slopsearx-o08-evaluation-input/1"
        || !matches!(input.stage_kind.as_str(), "development" | "confirmation")
        || input.source_stage_uuid.is_empty()
        || input.packet_stage_uuid.is_empty()
        || input.source_stage_uuid == input.packet_stage_uuid
        || input.selector["stage_uuid"] != input.source_stage_uuid
        || input.selector["reference_grade_receipt_sha256"] != input.reference_grade_receipt_sha256
        || input.answer_outputs["preassessment_receipt_sha256"]
            != input.reference_grade_receipt_sha256
    {
        return Err(
            "evaluation and wrapped grade closures do not bind the same registered stages".into(),
        );
    }
    let protocol = &material.protocol;
    let quality = &protocol["quality"];
    let min = protocol["task_use"]["additional_completed_tasks_each_minimum"]
        .as_i64()
        .ok_or("missing registered task-use threshold")?;
    let diagnostic = quality["useful_count_role"] == "diagnostic_only";
    let ids = task_ids(&input.tasks, 8)?;
    let nav_ids = task_ids(&input.navigation, 5)?;
    let tasks = input.tasks.iter().collect::<Vec<_>>();
    let orders = &input.selector["research_orders"];
    let membership = input.tasks.iter().all(pool_in_band)
        && BANDS.iter().all(|band| {
            input
                .tasks
                .iter()
                .filter(|row| row["band"] == *band)
                .count()
                == 4
        });
    let stability_ids = protocol["variants"]["task_indices"]
        .as_array()
        .ok_or("missing registered stability cases")?
        .iter()
        .map(|index| {
            index
                .as_u64()
                .and_then(|index| index.checked_sub(1))
                .and_then(|index| ids.get(index as usize).copied())
                .ok_or("invalid registered stability case")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let stable = stability(
        &stability_ids,
        orders,
        &input.stability_orders,
        quality["candidate_top10_overlap_minimum"]
            .as_f64()
            .ok_or("missing overlap threshold")?,
    );
    let navigation = navigation(input, &nav_ids);
    let nav_passed = (!navigation.values().any(Value::is_null)).then(|| {
        navigation
            .values()
            .all(|value| value.as_bool() == Some(true))
    });
    let resources = resources::evaluate(protocol, &input.resource_evidence, &input.selector);
    let a = scores::ranking(
        "A",
        &tasks,
        orders,
        &input.reference_outputs["cards"],
        quality,
        diagnostic,
    )?;
    let b = scores::ranking(
        "B",
        &tasks,
        orders,
        &input.reference_outputs["cards"],
        quality,
        diagnostic,
    )?;
    let r1 = assay(
        &input.answer_outputs["answers"],
        &input.task_catalogs,
        &ids,
        min,
        "R1",
    )?;
    let r2 = assay(
        &input.answer_outputs["answers"],
        &input.task_catalogs,
        &ids,
        min,
        "R2",
    )?;
    let aggregate = scores::task_use(
        &input.answer_outputs["answers"],
        &input.task_catalogs,
        &ids,
        min,
        &REVIEWERS,
    )?;
    let gates = json!({
        "complete_eligible_membership":membership.then_some(true),
        "candidate_complete_pool_permutation":if membership {complete_order(&input.tasks,&ids,orders)} else {None},
        "reference_A_ranking":a.passed,"reference_B_ranking":b.passed,
        "answer_R1_task_use":r1.passed,"answer_R2_task_use":r2.passed,
        "candidate_repeat_rotation_overlap":stable.passed,
        "exact_navigation_top1":nav_passed,"resource_and_terminal_guards":resources.passed
    });
    let overall = status(gates.as_object().expect("fixed evaluation gates"));
    let pools = ids
        .iter()
        .zip(&input.tasks)
        .map(|(id, row)| {
            (
                (*id).into(),
                json!(row["card_ids"].as_array().map(Vec::len)),
            )
        })
        .collect::<Map<_, _>>();
    let band_counts = BANDS
        .into_iter()
        .map(|band| {
            let observed = input
                .tasks
                .iter()
                .filter(|row| row["band"] == band)
                .collect::<Vec<_>>();
            let intents = INTENTS
                .into_iter()
                .map(|intent| {
                    (
                        intent.into(),
                        json!(
                            observed
                                .iter()
                                .filter(|row| row["intent"] == intent)
                                .count()
                        ),
                    )
                })
                .collect::<Map<_, _>>();
            (
                band.into(),
                json!({"task_count":observed.len(),"intents":intents}),
            )
        })
        .collect::<Map<_, _>>();
    let mut metrics = json!({
        "schema":"coverage-first-gate-calculation/1","scope":"mixed-workload-only","source_stage_uuid":input.source_stage_uuid,
        "packet_stage_uuid":input.packet_stage_uuid,"gates":gates,"pool_sizes":pools,"bands_and_intents":band_counts,
        "ranking":{"A":a.metrics,"B":b.metrics},"task_use_R1":r1.metrics,"task_use_R2":r2.metrics,
        "task_use_aggregate_diagnostic":aggregate.metrics,"stability":stable.metrics,"navigation":navigation,
        "resources":resources.metrics,"status":overall,
    });
    if use_companion {
        metrics["band_companion"] = band_qualification(input, material, diagnostic, min)?;
    }
    let mut receipt = json!({
        "schema":"coverage-first-gate-calculation-receipt/1","source_stage_uuid":input.source_stage_uuid,
        "packet_stage_uuid":input.packet_stage_uuid,"input_manifest_sha256":input_pin,
        "threshold_sha256":material.threshold_pin,"metrics_sha256":digest(&canonical(&metrics)?),"status":overall,
        "gates":gates,"quality_credit":false,"admission_created":false,
    });
    if use_companion {
        receipt["band_companion_sha256"] = json!(material.companion_pin);
        receipt["band_companion_status"] = metrics["band_companion"]["status"].clone();
        receipt["band_companion_gates"] = metrics["band_companion"]["gates"].clone();
    }
    Ok(Report { metrics, receipt })
}
