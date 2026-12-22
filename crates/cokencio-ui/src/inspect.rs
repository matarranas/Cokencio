use crate::{native::desktop::paths, Error, Result};
use cokencio_domain::{Capture, Catalog, GameId, Rules};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read, Write},
    path::Path,
};

pub fn inspect(input: Option<&Path>) -> Result<()> {
    let mut bytes = Vec::new();
    match input {
        Some(path) if path != Path::new("-") => bytes = std::fs::read(path)?,
        _ => {
            io::stdin().lock().read_to_end(&mut bytes)?;
        }
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let capture: Capture = serde_json::from_slice(bytes)?;
    let paths = paths()?;
    let mut catalog: Catalog = read_json(&paths.defaults.join("catalogo_es_mx.json"))?;
    match read_json::<Catalog>(&paths.data.join("catalogo_es_mx.json")) {
        Ok(local) => catalog.extend(local),
        Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let rules_path = paths.data.join("reglas_juego.json");
    let rules: Rules = match read_json(&rules_path) {
        Ok(rules) => rules,
        Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            read_json(&paths.defaults.join("reglas_juego.json"))?
        }
        Err(error) => return Err(error),
    };
    let mut upgrades = capture.upgrades(&rules)?;
    upgrades.sort_by_key(|upgrade| upgrade.finish);
    let upgrades: Vec<_> = upgrades.iter().map(|upgrade| {
        let name = upgrade.id.path.last().and_then(|id| catalog.get(id));
        json!({ "estructura": upgrade.id, "nombre": name, "cantidad": upgrade.count, "fin_estimado_ms": upgrade.finish })
    }).collect();
    let data = capture.raw_fields();
    let mut index = BTreeMap::new();
    for (category, value) in data {
        let mut ids = BTreeSet::new();
        let id_array = matches!(
            category.as_str(),
            "house_parts"
                | "skins"
                | "skins2"
                | "sceneries"
                | "sceneries2"
                | "building_variants"
                | "building_variants2"
                | "emotes"
        );
        collect_ids(value, id_array, &mut ids);
        if !ids.is_empty() {
            let rows: Vec<_> = ids
                .iter()
                .map(|id| json!({"id": id, "nombre": catalog.get(id)}))
                .collect();
            index.insert(category, rows);
        }
    }
    let output = json!({
        "capturado_en_ms": capture.captured_at(),
        "mejoras": upgrades,
        "indice_por_categoria": index,
        "datos": data,
    });
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, &output)?;
    writeln!(stdout)?;
    Ok(())
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_reader(std::fs::File::open(path)?)?)
}

fn collect_ids(value: &Value, id_array: bool, ids: &mut BTreeSet<GameId>) {
    match value {
        Value::Array(items) => {
            for item in items {
                if id_array {
                    if let Some(id) = item.as_u64() {
                        ids.insert(GameId(id));
                    }
                }
                collect_ids(item, false, ids);
            }
        }
        Value::Object(fields) => {
            if let Some(id) = fields.get("data").and_then(Value::as_u64) {
                ids.insert(GameId(id));
            }
            for (key, value) in fields {
                collect_ids(value, matches!(key.as_str(), "types" | "modules"), ids);
            }
        }
        _ => {}
    }
}
