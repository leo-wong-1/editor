//! Each language's runnable scanner over a real fixture, through the task builder its
//! `ContextProvider::runnables` uses.

use languages::bash::bash_tasks;
use languages::go::go_tasks;
use languages::json::composer_script_task;
use languages::json::package_script_task;
use languages::markdown::code_block_task;
use languages::package_json::PackageJsonData;
use languages::python::python_tasks;
use languages::typescript::js_test_tasks;
use task::SpawnInTerminal;
use task_test::assets;
use task_test::relative;
use task_test::runnable_contexts;

/// `row: command line (cwd)`, with the assets path written as `$ASSETS`.
fn line(row: usize, task: &SpawnInTerminal) -> String {
    let cwd = task.cwd.as_deref().map_or_else(|| "none".to_owned(), relative);
    format!("{row}: {} ({cwd})", task.command_label).replace(&*assets().to_string_lossy(), "$ASSETS")
}

fn package_json(file: &str) -> PackageJsonData {
    let path = assets().join(file);
    let contents = std::fs::read_to_string(&path).expect("fixture exists");
    PackageJsonData::new(path.as_path().into(), serde_json::from_str(&contents).expect("valid package.json"))
}

#[test]
fn markdown_code_blocks_run_their_code_from_the_file_folder() {
    let contexts = runnable_contexts("markdown/README.md");
    let tasks = contexts
        .iter()
        .filter_map(|(row, cx)| {
            let task = code_block_task(cx)?;
            Some((line(*row, &task), task.env["CODE_BLOCK"].clone()))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        tasks,
        [
            ("2: sh -c \"$CODE_BLOCK\" (markdown)", "echo \"hi from sh\"\n"),
            ("6: bash -c \"$CODE_BLOCK\" (markdown)", "ls\n"),
            ("10: zsh -c \"$CODE_BLOCK\" (markdown)", "pwd\n"),
            ("14: sh -c \"$CODE_BLOCK\" (markdown)", "id\n"),
            ("18: fish -c \"$CODE_BLOCK\" (markdown)", "set -l x 1\necho $x\n"),
            ("23: uv run python -c \"$CODE_BLOCK\" (markdown)", "print(\"hi from python\")\n"),
        ]
        .map(|(line, code)| (line.to_owned(), code.to_owned()))
    );
}

#[test]
fn python_offers_pytest_targets_and_module_main_from_the_worktree_root() {
    let contexts = runnable_contexts("python/test_calc.py");
    let mut tasks = contexts.iter().filter_map(|(row, cx)| Some(line(*row, &python_tasks(cx)?))).collect::<Vec<_>>();
    tasks.sort();
    assert_eq!(
        tasks,
        [
            "0: uv run python -m pytest \"python/test_calc.py::test_add\" (.)",
            "4: uv run python -m pytest \"python/test_calc.py::TestCalc\" (.)",
            "5: uv run python -m pytest \"python/test_calc.py::TestCalc::test_sub\" (.)",
            "9: uv run python -m python.test_calc (.)",
        ]
    );
}

#[test]
fn package_json_scripts_run_with_its_package_manager() {
    let contexts = runnable_contexts("json/package.json");
    let tags = contexts.iter().map(|(row, cx)| (*row, cx.tag.as_ref())).collect::<Vec<_>>();
    assert_eq!(tags, [(3, "package-script"), (3, "composer-script")]);
    let (row, cx) = &contexts[0];
    let package_manager = package_json("json/package.json").package_manager.unwrap();
    let task = package_script_task(cx, package_manager, cx.capture("script").unwrap().to_owned());
    assert_eq!(line(*row, &task), "3: pnpm run build (json)");
}

#[test]
fn composer_scripts_run_against_the_manifest_folder() {
    let contexts = runnable_contexts("json/php/composer.json");
    let (row, cx) = contexts.iter().find(|(_, cx)| cx.tag.as_ref() == "composer-script").unwrap();
    let task = composer_script_task(cx, cx.capture("script").unwrap().to_owned());
    assert_eq!(line(*row, &task), "2: composer -d $ASSETS/json/php lint (.)");
}

#[test]
fn go_offers_package_test_subtest_and_benchmark_runs() {
    let contexts = runnable_contexts("go/calc/calc_test.go");
    let mut tasks = contexts.iter().filter_map(|(row, cx)| Some(line(*row, &go_tasks(cx)?))).collect::<Vec<_>>();
    tasks.sort();
    assert_eq!(
        tasks,
        [
            "0: go test (go/calc)",
            "4: go test -run \\^TestAdd\\$ (go/calc)",
            "5: go test -v -run \\^TestAdd\\$/\\^small_numbers\\$ (go/calc)",
            "8: go test -benchmem -run='^$' -bench \\^BenchmarkAdd\\$ (go/calc)",
        ]
    );
}

#[test]
fn bash_scripts_run_from_the_worktree_root() {
    let contexts = runnable_contexts("bash/build.sh");
    let tasks = contexts
        .iter()
        .flat_map(|(row, cx)| bash_tasks(cx).into_iter().map(|task| line(*row, &task)))
        .collect::<Vec<_>>();
    assert_eq!(tasks, ["0: $ASSETS/bash/build.sh (.)"]);
}

#[test]
fn js_tests_run_with_the_runner_in_package_json() {
    let contexts = runnable_contexts("ts/calc.test.ts");
    let data = package_json("ts/package.json");
    let tasks = contexts
        .iter()
        .flat_map(|(row, cx)| js_test_tasks(cx, &data, "npm").into_iter().map(move |task| line(*row, &task)))
        .collect::<Vec<_>>();
    assert_eq!(
        tasks,
        ["2: npm exec -- vitest run --no-file-parallelism --testNamePattern \"adds\" $ASSETS/ts/calc.test.ts (ts)"]
    );
}
