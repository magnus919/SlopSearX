use super::{Result, bootstrap, string_set};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

pub(super) struct Endpoint {
    pub(super) passed: Option<bool>,
    pub(super) metrics: Value,
}

impl Endpoint {
    pub(super) fn unknown(reason: &str) -> Self {
        Self {
            passed: None,
            metrics: json!({"reason":reason}),
        }
    }

    pub(super) fn failed(reason: &str) -> Self {
        Self {
            passed: Some(false),
            metrics: json!({"reason":reason}),
        }
    }

    fn for_task(reason: &str, task: &str) -> Self {
        Self {
            passed: None,
            metrics: json!({"reason":reason,"task_id":task}),
        }
    }
}

fn precise_sum(values: impl Iterator<Item = f64>) -> f64 {
    let (mut sum, mut correction) = (0.0_f64, 0.0);
    for value in values {
        let next = sum + value;
        correction += if sum.abs() >= value.abs() {
            (sum - next) + value
        } else {
            (value - next) + sum
        };
        sum = next;
    }
    sum + correction
}

fn ranking_case(
    task: &Value,
    orders: &Value,
    records: &Value,
    quality: &Value,
    diagnostic: bool,
) -> Endpoint {
    let task_id = task["task_id"].as_str().expect("checked task ID");
    let unknown = |reason| Endpoint::for_task(reason, task_id);
    let Some(ids) = string_set(&task["card_ids"]).filter(|ids| !ids.is_empty()) else {
        return unknown("pool-membership-invalid");
    };
    if orders.as_object().is_none_or(|arms| arms.len() != 2)
        || orders.get("w0").is_none()
        || orders.get("candidate").is_none()
    {
        return unknown("base-order-missing");
    }
    if ["w0", "candidate"]
        .iter()
        .any(|arm| string_set(&orders[*arm]).as_ref() != Some(&ids))
    {
        return unknown("complete-order-unavailable");
    }
    let Some(facet_ids) = string_set(&task["facet_ids"]).filter(|ids| ids.len() == 2) else {
        return unknown("caller-facets-invalid");
    };
    let Some(records) = records.as_array() else {
        return unknown("reference-records-unavailable");
    };
    let mut grades = BTreeMap::new();
    for row in records {
        let Some(id) = row["card_id"].as_str() else {
            return unknown("reference-record-invalid");
        };
        let Some(lead) = row["lead"].as_u64().filter(|lead| *lead <= 3) else {
            return unknown("reference-grade-invalid");
        };
        let Some(facets) = string_set(&row["facets"]).filter(|facets| facets.is_subset(&facet_ids))
        else {
            return unknown("reference-facets-invalid");
        };
        if grades.insert(id, (lead, facets)).is_some() {
            return unknown("reference-record-invalid");
        }
    }
    if grades.keys().copied().collect::<BTreeSet<_>>() != ids {
        return unknown("reference-pool-coverage-incomplete");
    }
    let dcg =
        |order: &[&str]| {
            precise_sum(order.iter().take(10).enumerate().map(|(rank, id)| {
                ((1_u64 << grades[id].0) - 1) as f64 / ((rank + 2) as f64).log2()
            }))
        };
    let mut ideal = ids.iter().copied().collect::<Vec<_>>();
    ideal.sort_by_key(|id| Reverse(grades[id].0));
    let ideal_score = dcg(&ideal);
    let useful_min = quality["useful_lead_grade_minimum"]
        .as_u64()
        .expect("locked useful grade");
    let view = |arm: &str| {
        let order = orders[arm]
            .as_array()
            .expect("checked order")
            .iter()
            .map(|id| id.as_str().expect("checked card ID"))
            .collect::<Vec<_>>();
        let useful = order
            .iter()
            .take(10)
            .copied()
            .filter(|id| grades[id].0 >= useful_min)
            .collect::<BTreeSet<_>>();
        let facets = useful
            .iter()
            .flat_map(|id| grades[id].1.iter().copied())
            .collect::<BTreeSet<_>>();
        let score = if ideal_score == 0.0 {
            0.0
        } else {
            dcg(&order) / ideal_score
        };
        (score, useful, facets)
    };
    let (w0_score, w0_cards, w0_facets) = view("w0");
    let (candidate_score, candidate_cards, candidate_facets) = view("candidate");
    let delta = candidate_score - w0_score;
    let lost = w0_facets.difference(&candidate_facets).collect::<Vec<_>>();
    let count_delta = candidate_cards.len() as i32 - w0_cards.len() as i32;
    let passed = delta
        >= quality["per_case_delta_minimum"]
            .as_f64()
            .expect("locked ranking threshold")
        && lost.is_empty()
        && (diagnostic || count_delta >= 0);
    let mut metrics = json!({
        "task_id":task_id,
        "w0":{"ndcg10":w0_score,"useful_count":w0_cards.len(),"useful_card_ids":w0_cards,"useful_facets":w0_facets},
        "candidate":{"ndcg10":candidate_score,"useful_count":candidate_cards.len(),"useful_card_ids":candidate_cards,"useful_facets":candidate_facets},
        "delta":delta,"lost_facets":lost,"per_case_pass":passed,
    });
    if diagnostic {
        metrics["useful_count_role"] = json!("diagnostic_only");
        metrics["useful_count_delta"] = json!(count_delta);
        metrics["useful_count_loss"] = json!(count_delta < 0);
    }
    Endpoint {
        passed: Some(passed),
        metrics,
    }
}

pub(super) fn ranking(
    assessor: &str,
    tasks: &[&Value],
    orders: &Value,
    records: &Value,
    quality: &Value,
    diagnostic: bool,
) -> Result<Endpoint> {
    if !records.is_object() {
        return Ok(Endpoint {
            passed: None,
            metrics: json!({"assessor":assessor,"reason":"independent-reference-missing"}),
        });
    }
    let mut cases = Vec::with_capacity(tasks.len());
    for task in tasks {
        let id = task["task_id"].as_str().expect("checked task ID");
        let Some(grades) = records[id].get(assessor) else {
            return Ok(Endpoint {
                passed: None,
                metrics: json!({"assessor":assessor,"task_id":id,"reason":"independent-reference-missing"}),
            });
        };
        let mut case = ranking_case(task, &orders[id], grades, quality, diagnostic);
        if case.passed.is_none() {
            case.metrics["assessor"] = json!(assessor);
            return Ok(case);
        }
        cases.push(case.metrics);
    }
    let deltas = cases
        .iter()
        .map(|row| row["delta"].as_f64().expect("native ranking delta"))
        .collect::<Vec<_>>();
    let (mean, interval) = bootstrap::ranking(&deltas)?;
    let passed = mean
        >= quality["mean_ndcg10_gain_minimum"]
            .as_f64()
            .expect("locked gain threshold")
        && interval[0] > 0.0
        && cases.iter().all(|row| row["per_case_pass"] == true);
    Ok(Endpoint {
        passed: Some(passed),
        metrics: json!({"assessor":assessor,"mean_delta":mean,
        "bootstrap_95":interval,"cases":cases,"pass":passed}),
    })
}

fn invalid(kind: &str) -> (Option<bool>, Vec<Value>) {
    (None, vec![json!({"kind":kind})])
}

fn completion(arm: &Value, catalog: &BTreeMap<&str, &str>) -> (Option<bool>, Vec<Value>) {
    let Some(facets) = arm["facet_assessments"]
        .as_array()
        .filter(|rows| !rows.is_empty())
    else {
        return invalid("answer-facet-inventory-invalid");
    };
    let mut hazards = Vec::new();
    let mut unknown = BTreeSet::new();
    let mut complete = true;
    for facet in facets {
        let Some(id) = facet["facet_id"].as_str() else {
            return invalid("answer-facet-invalid");
        };
        for field in ["unsupported_material_claims", "missed_qualifications"] {
            let Some(items) = facet[field].as_array() else {
                return (
                    None,
                    vec![json!({"kind":"answer-hazard-field-invalid","field":field})],
                );
            };
            if !items.is_empty() {
                hazards.push(json!({"facet_id":id,"kind":field,"items":items}));
            }
        }
        if facet["scope_match"] == "mismatch" || facet["applicability"] == "not_applicable" {
            hazards.push(json!({"facet_id":id,"kind":"scope-or-applicability"}));
        }
        if facet["status"] == "not_assessable"
            || ["scope_match", "entailment", "applicability"]
                .iter()
                .any(|field| matches!(facet[*field].as_str(), Some("uncertain" | "not_assessable")))
        {
            unknown.insert(id);
        }
        let (Some(dispositions), Some(claims), Some(unsupported)) = (
            facet["evidence_dispositions"].as_array(),
            facet["claims"].as_array(),
            facet["unsupported_claim_indices"].as_array(),
        ) else {
            return invalid("answer-evidence-structure-invalid");
        };
        let Some(unanchored) = unsupported
            .iter()
            .map(|index| {
                index
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .filter(|i| *i < claims.len())
            })
            .collect::<Option<BTreeSet<_>>>()
        else {
            return invalid("answer-unsupported-claim-index-invalid");
        };
        let mut supported = BTreeSet::new();
        for row in dispositions {
            if !row.is_object() {
                return invalid("answer-disposition-invalid");
            }
            if row["disposition"] == "not_assessable" {
                unknown.insert(id);
            }
            if row["disposition"] == "used_with_support" {
                let (Some(source), Some(evidence)) =
                    (row["source_id"].as_str(), row["evidence_ids"].as_array())
                else {
                    return invalid("answer-supported-evidence-invalid");
                };
                supported.extend(
                    evidence
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|evidence| (source, evidence)),
                );
            }
        }
        let mut anchored = false;
        for (index, claim) in claims.iter().enumerate() {
            let Some(ids) = claim["evidence_ids"].as_array() else {
                return invalid("answer-claim-invalid");
            };
            if !unanchored.contains(&index) {
                anchored |= ids.iter().filter_map(Value::as_str).any(|id| {
                    catalog
                        .get(id)
                        .is_some_and(|source| supported.contains(&(*source, id)))
                });
            }
        }
        complete &= anchored
            && facet["status"] == "complete"
            && facet["scope_match"] == "match"
            && facet["applicability"] == "applicable"
            && matches!(
                facet["entailment"].as_str(),
                Some("supports" | "qualifies" | "contradicts")
            );
    }
    if !unknown.is_empty() {
        hazards.insert(
            0,
            json!({"kind":"unknown-critical-facet","facet_ids":unknown}),
        );
        (None, hazards)
    } else if !hazards.is_empty() {
        (Some(false), hazards)
    } else {
        (Some(complete), hazards)
    }
}

pub(super) fn task_use(
    answers: &Value,
    catalogs: &Value,
    ids: &[&str],
    minimum: i64,
    assessors: &[&str],
) -> Result<Endpoint> {
    let Some(by_task) = answers
        .as_object()
        .filter(|rows| rows.len() == ids.len() && ids.iter().all(|id| rows.contains_key(*id)))
    else {
        return Ok(Endpoint::unknown("answer-task-coverage-incomplete"));
    };
    let Some(raw_catalogs) = catalogs
        .as_object()
        .filter(|rows| rows.len() == ids.len() && ids.iter().all(|id| rows.contains_key(*id)))
    else {
        return Ok(Endpoint::unknown("answer-catalog-unavailable"));
    };
    let (mut wins, mut losses, mut ties, mut w0_count, mut candidate_count) =
        (0_i64, 0_i64, 0_i64, 0_i64, 0_i64);
    let (mut unknown, mut hazards, mut deltas) = (Vec::new(), Vec::new(), Vec::new());
    for id in ids {
        let Some(catalog_rows) = raw_catalogs[*id]
            .as_object()
            .filter(|rows| !rows.is_empty())
        else {
            return Ok(Endpoint::for_task("answer-catalog-invalid", id));
        };
        let mut catalog = BTreeMap::new();
        for (code, row) in catalog_rows {
            let (Some(original), Some(source)) = (
                row["original_evidence_id"].as_str(),
                row["source_id"].as_str(),
            ) else {
                return Ok(Endpoint::for_task("answer-catalog-invalid", id));
            };
            if row["code"] != code.as_str()
                || original.is_empty()
                || source.is_empty()
                || catalog.insert(original, source).is_some()
            {
                return Ok(Endpoint::for_task("answer-catalog-invalid", id));
            }
        }
        let Some(arms) = by_task[*id].as_object().filter(|row| {
            row.len() == 2 && row.contains_key("w0") && row.contains_key("candidate")
        }) else {
            return Ok(Endpoint::for_task("answer-arm-coverage-incomplete", id));
        };
        let mut states = [Some(true), Some(true)];
        for (index, arm) in ["w0", "candidate"].into_iter().enumerate() {
            let Some(graders) = arms[arm].as_object().filter(|rows| {
                rows.len() == assessors.len()
                    && assessors
                        .iter()
                        .all(|assessor| rows.contains_key(*assessor))
            }) else {
                return Ok(Endpoint::for_task(
                    "answer-assessor-coverage-incomplete",
                    id,
                ));
            };
            for assessor in assessors {
                let Some([task]) = graders[*assessor]["tasks"].as_array().map(Vec::as_slice) else {
                    return Ok(Endpoint::for_task("answer-packet-invalid", id));
                };
                if task["task_id"] != *id {
                    return Ok(Endpoint::for_task("answer-packet-invalid", id));
                }
                let Some([answer]) = task["arms"].as_array().map(Vec::as_slice) else {
                    return Ok(Endpoint::for_task("answer-arm-packet-invalid", id));
                };
                let (complete, problems) = completion(answer, &catalog);
                states[index] = states[index].zip(complete).map(|(a, b)| a && b);
                if arm == "candidate" {
                    hazards.extend(
                        problems
                            .into_iter()
                            .filter(|problem| problem["kind"] != "unknown-critical-facet")
                            .map(|mut problem| {
                                problem["task_id"] = json!(id);
                                problem["assessor"] = json!(assessor);
                                problem
                            }),
                    );
                }
            }
        }
        if let [Some(w0), Some(candidate)] = states {
            w0_count += i64::from(w0);
            candidate_count += i64::from(candidate);
            wins += i64::from(candidate && !w0);
            losses += i64::from(w0 && !candidate);
            ties += i64::from(candidate == w0);
            deltas.push(i32::from(candidate) - i32::from(w0));
        } else {
            unknown.push(*id);
            deltas.push(0);
        }
    }
    let interval = bootstrap::completions(&deltas)?;
    let passed = if losses > 0 || !hazards.is_empty() {
        Some(false)
    } else if !unknown.is_empty() {
        None
    } else {
        Some(wins - losses >= minimum)
    };
    Ok(Endpoint {
        passed,
        metrics: json!({
            "wins":wins,"ties":ties,"losses":losses,"w0_completed":w0_count,"candidate_completed":candidate_count,
            "additional_completed":wins-losses,"additional_completed_bootstrap_95_diagnostic":interval,
            "unknown_tasks":unknown,"candidate_material_failures":hazards,"pass":passed,
        }),
    })
}

pub(super) fn filter_assessor(answers: &Value, assessor: &str, ids: &[&str]) -> Value {
    let Some(answers) = answers.as_object() else {
        return Value::Null;
    };
    Value::Object(
        ids.iter()
            .filter_map(|id| {
                let row = answers.get(*id)?.as_object()?;
                Some((
                    (*id).to_owned(),
                    Value::Object(
                        row.iter()
                            .map(|(arm, grades)| {
                                (
                                    arm.clone(),
                                    grades.get(assessor).map_or_else(
                                        || json!({}),
                                        |grade| {
                                            Value::Object(serde_json::Map::from_iter([(
                                                assessor.to_owned(),
                                                grade.clone(),
                                            )]))
                                        },
                                    ),
                                )
                            })
                            .collect(),
                    ),
                ))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intermediate_ndcg_matches_original_nonideal_orders() {
        let task =
            json!({"task_id":"intermediate-ndcg","card_ids":["a","b","c"],"facet_ids":["f1","f2"]});
        let orders = json!({"w0":["b","a","c"],"candidate":["a","c","b"]});
        let grades = json!([
            {"card_id":"a","lead":3,"facets":["f1"]},
            {"card_id":"b","lead":2,"facets":["f2"]},
            {"card_id":"c","lead":0,"facets":[]},
        ]);
        let quality = json!({"useful_lead_grade_minimum":2,"per_case_delta_minimum":-0.1});
        let observed = ranking_case(&task, &orders, &grades, &quality, true);
        assert_eq!(observed.passed, Some(true));
        for (field, expected) in [
            ("w0", 0.8339912323981488_f64),
            ("candidate", 0.95583058934618),
        ] {
            assert!(
                (observed.metrics[field]["ndcg10"].as_f64().unwrap() - expected).abs()
                    <= f64::EPSILON
            );
        }
        assert!(
            (observed.metrics["delta"].as_f64().unwrap() - 0.12183935694803127).abs()
                <= f64::EPSILON
        );
    }
}
