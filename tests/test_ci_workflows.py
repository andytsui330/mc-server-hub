"""Run the configured Windows steps; failing tools must fail the step."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
POWERSHELL = shutil.which("pwsh")
WORKFLOWS = ("ci.yml", "package-windows.yml")
# 會回傳結束代碼的外部程式；pwsh 只看一個步驟裡「最後一個」外部程式的結束代碼。
NATIVE_TOOLS = ("cargo", "npm", "npx", "node", "python", "py", "rustup", "git")
# 一段指令（以換行或 ; 分開）是不是外部程式：可以先指定給變數、用 & 呼叫、帶引號或完整路徑。
NATIVE_LINE = re.compile(r"""^\s*(?:\$[\w:]+\s*=\s*)?(?:&\s*)?["']?(?:[^"';\s]*[\\/])?(?:%s)(?:\.exe|\.cmd)?["']?(?:\s|$)""" % "|".join(NATIVE_TOOLS))
EXIT_CHECK = re.compile(r"^\s*if\s*\(\s*\$LASTEXITCODE\s+-ne\s+0\s*\)\s*\{\s*exit\s+\$LASTEXITCODE\s*\}\s*$")
ALL_TESTS = "python -B -m unittest discover -s tests -p test_*.py -v"


def workflow_jobs(name):
    workflow = json.loads((ROOT / ".github/workflows" / name).read_text(encoding="utf-8"))
    return workflow["jobs"]


def run_lines(step):
    return [line for line in step.get("run", "").replace("\r\n", "\n").split("\n") if line.strip()]


def run_segments(step):
    """每一段指令：換行與 ; 都會讓 pwsh 接著跑下一段（不管前一段成功與否）。"""
    return [seg.strip() for line in run_lines(step) for seg in line.split(";") if seg.strip()]


class WorkflowContractTests(unittest.TestCase):
    """不用 pwsh 也能跑（Mac、沒裝 pwsh 的 Windows）：CI 設定本身不能留下吞掉失敗的寫法。"""

    def test_ci_runs_every_python_test_file_not_only_release_support(self):
        found = sorted(p.name for p in (ROOT / "tests").glob("test_*.py"))
        self.assertIn("test_ci_workflows.py", found)
        self.assertIn("test_release_support.py", found)
        for name in WORKFLOWS:
            with self.subTest(workflow=name):
                runs = [s.get("run", "") for job in workflow_jobs(name).values() for s in job["steps"]]
                self.assertIn(ALL_TESTS, runs)
                self.assertFalse([r for r in runs if "unittest" in r and r != ALL_TESTS],
                                 "不能另外只跑部分 Python 測試")

    def test_no_step_can_swallow_a_failure(self):
        for name in WORKFLOWS:
            for job_name, job in workflow_jobs(name).items():
                self.assertNotIn("continue-on-error", job)
                self.assertEqual(job.get("defaults", {}).get("run", {}).get("shell"), "pwsh", f"{name}:{job_name}")
                for step in job["steps"]:
                    label = f"{name}:{step.get('name') or step.get('uses')}"
                    with self.subTest(step=label):
                        self.assertNotIn("continue-on-error", step)
                        self.assertNotIn("shell", step, "步驟不能改用別的 shell（失敗規則不同）")
                        lines = run_lines(step)
                        text = "\n".join(lines)
                        for bad in ("|| true", "|| exit 0", "exit 0", "$LASTEXITCODE = 0", "$global:LASTEXITCODE = 0",
                                    "-ErrorAction SilentlyContinue", "-ErrorAction Ignore", "ErrorActionPreference = 'Continue'"):
                            self.assertNotIn(bad, text)
                        # 外部程式不是最後一段時，下一段一定要檢查結束代碼，否則前面的失敗會被吞掉。
                        segments = run_segments(step)
                        for i, seg in enumerate(segments[:-1]):
                            if NATIVE_LINE.match(seg):
                                self.assertRegex(segments[i + 1], EXIT_CHECK, f"{label}「{seg}」之後沒有檢查結束代碼")

    def test_native_command_detection_covers_common_spellings(self):
        for seg in ("cargo test --workspace", "& cargo build", "$out = npm ci", '& "C:/tools/cargo.exe" build', "python -B x.py", "git status"):
            self.assertRegex(seg, NATIVE_LINE)
        for seg in ("Write-Host cargo", "$dir = Join-Path a b", "if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }", "New-Item x"):
            self.assertNotRegex(seg, NATIVE_LINE)
        self.assertEqual(run_segments({"run": "cargo build; cargo test\nnpm ci"}), ["cargo build", "cargo test", "npm ci"])

    def test_rust_steps_keep_strict_flags(self):
        runs = [s.get("run", "") for s in workflow_jobs("ci.yml")["verify"]["steps"]]
        tests = [r for r in runs if r.startswith("cargo test ")]
        lint = [r for r in runs if r.startswith("cargo clippy ")]
        self.assertEqual(len(tests), 1)
        self.assertEqual(len(lint), 1)
        for flag in ("--workspace", "--locked", "--no-fail-fast"):
            self.assertIn(flag, tests[0].split())
        for flag in ("--workspace", "--all-targets", "--locked"):
            self.assertIn(flag, lint[0].split())
        self.assertTrue(lint[0].endswith("-- -D warnings"))

    def test_isolated_data_folder_is_set_before_anything_runs(self):
        for name in WORKFLOWS:
            workflow = json.loads((ROOT / ".github/workflows" / name).read_text(encoding="utf-8"))
            self.assertNotIn("MCHUB_DATA_DIR", json.dumps(workflow.get("env", {})), "不能在 workflow 層改掉隔離資料夾")
            for job_name, job in workflow["jobs"].items():
              with self.subTest(workflow=name, job=job_name):
                self.assertNotIn("MCHUB_DATA_DIR", json.dumps(job.get("env", {})), "不能在 job 層改掉隔離資料夾")
                steps = job["steps"]
                first = steps[0]
                self.assertEqual(first.get("name"), "Isolate app data folder")
                self.assertIn("[System.IO.Path]::GetTempPath()", first["run"])
                self.assertIn("MCHUB_DATA_DIR=", first["run"])
                self.assertIn("$env:GITHUB_ENV", first["run"])
                self.assertNotIn("RUNNER_TEMP", first["run"], "RUNNER_TEMP 跟測試用的 TEMP 不同，路徑比對會失敗")
                for step in steps:
                    self.assertNotIn("MCHUB_DATA_DIR", json.dumps(step.get("env", {})), "不能在別處改掉隔離資料夾")
                for step in steps[1:]:
                    self.assertNotIn("MCHUB_DATA_DIR", step.get("run", ""), "只有第一步可以設定隔離資料夾")


@unittest.skipUnless(os.name == "nt" and POWERSHELL, "Windows PowerShell workflow tests")
class WindowsWorkflowTests(unittest.TestCase):
    def steps(self, name):
        workflow = json.loads((ROOT / ".github/workflows" / name).read_text(encoding="utf-8"))
        return next(iter(workflow["jobs"].values()))["steps"]

    def run_step(self, script, folder, fail_at=None):
        """fail_at=None：cargo test 與 npm 失敗、其他成功（原本的情境）。
        fail_at=N：所有外部程式都換成計數器，只有第 N 次呼叫失敗（0＝都成功），呼叫次數寫在 calls.txt。"""
        tools = folder / "tools"
        tools.mkdir()
        counter = folder / "calls.txt"
        if fail_at is not None:
            shim = ('@echo off\nsetlocal\nset c=0\nif exist "%MCHUB_CI_CALLS%" set /p c=<"%MCHUB_CI_CALLS%"\n'
                    'set /a c=c+1\n>"%MCHUB_CI_CALLS%" echo %c%\nif "%c%"=="%MCHUB_CI_FAIL_AT%" exit /b 101\nexit /b 0\n')
            for tool in NATIVE_TOOLS:
                (tools / f"{tool}.cmd").write_text(shim, encoding="ascii")
        else:
            (tools / "cargo.cmd").write_text('@echo off\nif "%1"=="test" exit /b 101\nexit /b 0\n', encoding="ascii")
            (tools / "npm.cmd").write_text("@echo off\nexit /b 101\n", encoding="ascii")
        native_temp = folder / "native-temp"
        native_temp.mkdir()
        runner_temp = folder / "runner-temp"
        runner_temp.mkdir()
        github_env = folder / "github-env.txt"
        env = dict(os.environ, PATH=str(tools) + os.pathsep + os.environ["PATH"],
                   TEMP=str(native_temp), TMP=str(native_temp),
                   RUNNER_TEMP=str(runner_temp), GITHUB_ENV=str(github_env),
                   GITHUB_RUN_ID="123", GITHUB_RUN_ATTEMPT="1",
                   MCHUB_CI_CALLS=str(counter), MCHUB_CI_FAIL_AT=str(fail_at or 0))
        # Same failure policy and final native exit-code check as the Actions pwsh shell.
        wrapped = ("$ErrorActionPreference = 'Stop'\n" + script
                   + "\nif (Test-Path variable:\\LASTEXITCODE) { exit $LASTEXITCODE }\n")
        result = subprocess.run([POWERSHELL, "-NoProfile", "-NonInteractive", "-Command", wrapped],
                                env=env, capture_output=True, text=True, timeout=30)
        return result, github_env, native_temp

    def test_rust_failure_fails_the_configured_test_step(self):
        step = next(s for s in self.steps("ci.yml") if "cargo test " in s.get("run", ""))
        with tempfile.TemporaryDirectory(prefix="mchub-ci-exit-") as temp:
            result, _, _ = self.run_step(step["run"], Path(temp))
            self.assertEqual(result.returncode, 101, result.stdout + result.stderr)

    def test_failed_npm_install_fails_each_workflow_step(self):
        for name in ("ci.yml", "package-windows.yml"):
            with self.subTest(workflow=name), tempfile.TemporaryDirectory(prefix="mchub-ci-npm-") as temp:
                step = next(s for s in self.steps(name) if "npm ci " in s.get("run", ""))
                result, _, _ = self.run_step(step["run"], Path(temp))
                self.assertEqual(result.returncode, 101, result.stdout + result.stderr)

    def test_every_native_call_failure_fails_its_step(self):
        """每個步驟裡的每一次外部程式呼叫，單獨失敗時整個步驟都要失敗（包括不是最後一個的）。"""
        for name in WORKFLOWS:
            for step in self.steps(name):
                if not any(NATIVE_LINE.match(seg) for seg in run_segments(step)):
                    continue
                with self.subTest(workflow=name, step=step.get("name")):
                    with tempfile.TemporaryDirectory(prefix="mchub-ci-count-") as temp:
                        result, _, _ = self.run_step(step["run"], Path(temp), fail_at=0)
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                        calls = int((Path(temp) / "calls.txt").read_text(encoding="ascii").strip())
                    self.assertGreaterEqual(calls, 1, "這個步驟應該至少呼叫一次外部程式")
                    for n in range(1, calls + 1):
                        with tempfile.TemporaryDirectory(prefix="mchub-ci-fail-") as temp:
                            result, _, _ = self.run_step(step["run"], Path(temp), fail_at=n)
                            self.assertNotEqual(result.returncode, 0, f"第 {n} 次呼叫失敗被吞掉：" + result.stdout + result.stderr)

    def test_counter_harness_catches_a_swallowed_failure(self):
        """測試工具本身：前一個外部程式失敗、後一個成功的寫法，一定要被抓到（否則上面那個測試沒有意義）。"""
        with tempfile.TemporaryDirectory(prefix="mchub-ci-self-") as temp:
            result, _, _ = self.run_step("cargo build\ncargo test", Path(temp), fail_at=1)
            self.assertEqual(result.returncode, 0, "計數器沒有讓第 1 次失敗、第 2 次成功")
        with tempfile.TemporaryDirectory(prefix="mchub-ci-self-") as temp:
            result, _, _ = self.run_step("cargo build\nif ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }\ncargo test", Path(temp), fail_at=1)
            self.assertEqual(result.returncode, 101, result.stdout + result.stderr)

    def test_isolated_data_uses_the_native_temp_not_runner_temp(self):
        for name in ("ci.yml", "package-windows.yml"):
            with self.subTest(workflow=name), tempfile.TemporaryDirectory(prefix="mchub-ci-path-") as temp:
                step = next(s for s in self.steps(name) if s.get("name") == "Isolate app data folder")
                result, github_env, native_temp = self.run_step(step["run"], Path(temp))
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                values = dict(line.split("=", 1) for line in github_env.read_text(encoding="utf-8-sig").splitlines())
                data = Path(values["MCHUB_DATA_DIR"])
                self.assertTrue(data.resolve().is_relative_to(native_temp.resolve()), str(data))
                self.assertTrue(data.is_dir())


if __name__ == "__main__":
    unittest.main()
