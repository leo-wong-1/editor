use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use rustc_hash::FxHashMap;
use serde_json::Value;

#[derive(Clone, Debug)]
pub(crate) struct PackageJson {
    pub(crate) mtime: SystemTime,
    pub(crate) data: PackageJsonData,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PackageJsonData {
    pub(crate) jest_package_path: Option<Arc<Path>>,
    pub(crate) mocha_package_path: Option<Arc<Path>>,
    pub(crate) vitest_package_path: Option<Arc<Path>>,
    pub(crate) jasmine_package_path: Option<Arc<Path>>,
    pub(crate) bun_package_path: Option<Arc<Path>>,
    pub(crate) node_package_path: Option<Arc<Path>>,
    pub(crate) package_manager: Option<&'static str>,
}

impl PackageJsonData {
    pub(crate) fn new(path: &Path, package_json: &FxHashMap<String, Value>) -> Self {
        let path: Arc<Path> = Arc::from(path);
        let mut jest_package_path = None;
        let mut mocha_package_path = None;
        let mut vitest_package_path = None;
        let mut jasmine_package_path = None;
        let mut bun_package_path = None;
        let mut node_package_path = None;
        if let Some(Value::Object(dependencies)) = package_json.get("devDependencies") {
            if dependencies.contains_key("jest") {
                jest_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dependencies.contains_key("mocha") {
                mocha_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dependencies.contains_key("vitest") {
                vitest_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dependencies.contains_key("jasmine") {
                jasmine_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dependencies.contains_key("@types/bun") {
                bun_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dependencies.contains_key("@types/node") {
                node_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
        }
        if let Some(Value::Object(dev_dependencies)) = package_json.get("dependencies") {
            if dev_dependencies.contains_key("jest") {
                jest_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dev_dependencies.contains_key("mocha") {
                mocha_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dev_dependencies.contains_key("vitest") {
                vitest_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dev_dependencies.contains_key("jasmine") {
                jasmine_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dev_dependencies.contains_key("@types/bun") {
                bun_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
            if dev_dependencies.contains_key("@types/node") {
                node_package_path.get_or_insert_with(|| Arc::clone(&path));
            }
        }

        let package_manager = package_manager_from_package_json(package_json);

        Self {
            jest_package_path,
            mocha_package_path,
            vitest_package_path,
            jasmine_package_path,
            bun_package_path,
            node_package_path,
            package_manager,
        }
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.jest_package_path = self.jest_package_path.take().or(other.jest_package_path);
        self.mocha_package_path = self.mocha_package_path.take().or(other.mocha_package_path);
        self.vitest_package_path = self.vitest_package_path.take().or(other.vitest_package_path);
        self.jasmine_package_path = self.jasmine_package_path.take().or(other.jasmine_package_path);
        self.bun_package_path = self.bun_package_path.take().or(other.bun_package_path);
        self.node_package_path = self.node_package_path.take().or(other.node_package_path);
        self.package_manager = self.package_manager.or(other.package_manager);
    }
}

fn package_manager_from_package_json(package_json: &FxHashMap<String, Value>) -> Option<&'static str> {
    package_json.get("packageManager").and_then(|value| value.as_str()).and_then(package_manager_name).or_else(|| {
        package_json
            .get("devEngines")
            .and_then(|value| value.as_object())
            .and_then(|dev_engines| dev_engines.get("packageManager"))
            .and_then(package_manager_from_dev_engine)
    })
}

fn package_manager_from_dev_engine(value: &Value) -> Option<&'static str> {
    match value {
        Value::Object(package_manager) => {
            package_manager.get("name").and_then(|name| name.as_str()).and_then(package_manager_name)
        }
        Value::Array(package_managers) => package_managers.iter().find_map(package_manager_from_dev_engine),
        _ => None,
    }
}

fn package_manager_name(value: &str) -> Option<&'static str> {
    let value = value.split_once('@').map_or(value, |(name, _)| name);
    match value {
        "pnpm" => Some("pnpm"),
        "yarn" => Some("yarn"),
        "npm" => Some("npm"),
        "bun" => Some("bun"),
        _ => None,
    }
}
