//! Read only the scalar intelligence/speed fields from OMP's public compact
//! catalogue. Format: oh-my-pi/packages/catalog/src/model-catalog-format.ts (MIT).
//! No JavaScript execution, recursive graph expansion or provider requests.
use super::*;

pub const URL: &str =
    "https://raw.githubusercontent.com/can1357/oh-my-pi/main/packages/catalog/src/models.json";

pub fn parse(value: &Value) -> Result<HashMap<String, Vec<BenchmarkScore>>, String> {
    if value["version"] != 1 {
        return Err("Unsupported OMP public catalogue version".into());
    }
    let keys = value["keys"]
        .as_array()
        .ok_or("OMP catalogue keys missing")?;
    let nodes = value["nodes"]
        .as_array()
        .ok_or("OMP catalogue nodes missing")?;
    let providers = value["providers"]
        .as_array()
        .ok_or("OMP catalogue providers missing")?;
    // int/tps/id are object scalar properties. Boolean shapes and compat deltas
    // only affect other fields, so they do not need to be expanded.
    let field = |encoded: &Value, key: &str| -> Result<Option<Value>, String> {
        let reference = encoded
            .as_array()
            .filter(|a| a.len() == 1)
            .and_then(|a| a[0].as_u64())
            .ok_or("Invalid OMP object reference")?;
        let node = usize::try_from(reference)
            .ok()
            .and_then(|i| nodes.get(i))
            .ok_or("OMP object reference out of bounds")?;
        if node[0] != 0 {
            return Err("Expected OMP object node".into());
        }
        let props = node[1]
            .as_array()
            .filter(|p| p.len() % 2 == 0)
            .ok_or("Invalid OMP object properties")?;
        for pair in props.chunks_exact(2) {
            let index = pair[0]
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .and_then(|i| keys.get(i))
                .and_then(Value::as_str)
                .ok_or("Invalid OMP property key")?;
            if index == key {
                return Ok(Some(pair[1].clone()));
            }
        }
        Ok(None)
    };
    let mut result = HashMap::new();
    for provider in providers {
        let name = provider[0]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("Invalid OMP provider")?;
        let constants = &provider[1];
        let rows = provider[2].as_array().ok_or("Invalid OMP provider rows")?;
        for row in rows {
            let id = field(&row[1], "id")?
                .or(field(constants, "id")?)
                .unwrap_or_else(|| row[0].clone());
            let id = id
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Invalid OMP model ID")?;
            let mut scores = Vec::new();
            for (key, metric, method) in [
                (
                    "int",
                    "Intelligence",
                    "OMP registry-reported index; evaluation method and index version not supplied",
                ),
                (
                    "tps",
                    "Estimated speed (tok/s)",
                    "OMP registry estimate for this exact provider/model; not a local measurement",
                ),
            ] {
                let reported = field(&row[1], key)?.or(field(constants, key)?);
                let Some(score) = reported
                    .as_ref()
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite() && *n >= 0. && (key != "tps" || *n > 0.))
                else {
                    continue;
                };
                scores.push(BenchmarkScore {
                    metric: metric.into(),
                    score,
                    source: format!("OMP public catalogue: {URL}"),
                    date: None,
                    method: Some(method.into()),
                });
            }
            if !scores.is_empty() {
                result.insert(format!("{name}/{id}"), scores);
            }
        }
    }
    if result.is_empty() {
        return Err("OMP public catalogue contained no metrics".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> Value {
        json!({"version":1,"keys":["int","tps","id"],"nodes":[
            [0,[0,50,1,100],0,[]],
            [0,[0,60,1,[-1]],0,[]],
            [0,[1,250,2,"actual-model"],0,[]]
        ],"providers":[["host",[0],[["one",[1]],["alias",[2]]]]]})
    }
    #[test]
    fn row_values_override_constants_and_explicit_undefined_is_absent() {
        let rows = parse(&fixture()).unwrap();
        assert_eq!(rows["host/one"].len(), 1);
        assert_eq!(rows["host/one"][0].score, 60.);
        assert_eq!(rows["host/actual-model"][0].score, 50.);
        assert_eq!(rows["host/actual-model"][1].score, 250.);
        assert!(rows["host/one"][0].date.is_none());
        assert!(rows["host/one"][0].source.contains(URL));
    }
    #[test]
    fn invalid_references_formats_and_missing_metrics_do_not_replace_cache() {
        let mut f = fixture();
        f["version"] = json!(2);
        assert!(parse(&f).is_err());
        f = fixture();
        f["providers"][0][1] = json!([999999]);
        assert!(parse(&f).is_err());
        f = fixture();
        f["nodes"][0][1] = json!([0]);
        assert!(parse(&f).is_err());
        f = fixture();
        f["nodes"][0][1] = json!([]);
        f["nodes"][1][1] = json!([0, -1]);
        f["nodes"][2][1] = json!([1, 0]);
        assert!(parse(&f).is_err());
    }
}
