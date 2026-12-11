#!/usr/bin/env python3
import pathlib
import shutil
import subprocess
import sys
import tempfile

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")


def run_candidate_tests(lang: str, work: pathlib.Path) -> tuple[str, int, str]:
    if lang == "rift":
        chk = subprocess.run([shutil.which("rift") or "rift", "check", "."], cwd=str(work), capture_output=True, text=True, timeout=15)
        if chk.returncode != 0:
            return ("build_fail", chk.returncode, chk.stdout + chk.stderr)
        p = subprocess.run([shutil.which("rift") or "rift", "run", "."], cwd=str(work), capture_output=True, text=True, timeout=15)
        return ("ran", p.returncode, p.stdout.strip())
    else:
        chk = subprocess.run([shutil.which("tsc") or "tsc", "-p", "."], cwd=str(work), capture_output=True, text=True, timeout=15)
        if chk.returncode != 0:
            return ("build_fail", chk.returncode, chk.stdout + chk.stderr)
        p = subprocess.run([shutil.which("node") or "node", "--experimental-strip-types", "--no-warnings", "main.ts"], cwd=str(work), capture_output=True, text=True, timeout=15)
        return ("ran", p.returncode, p.stdout.strip())


TRUSTED_MAIN_RIFT = '''module main

import tests

function main() -> Unit
effects { io }
{
  match tests.run_tests() {
    Ok(_) => {
      print("TESTS_OK")
      print("__MUTATION_TESTS_OK__")
    }
    Err(msg) => {
      print("TESTS_FAIL: " + msg)
      print("__MUTATION_ASSERT_FAIL__")
      set_exit_status(1)
    }
  }
}
'''

TRUSTED_MAIN_TS = '''import { runTests } from "./tests.ts";

try {
  runTests();
  console.log("TESTS_OK");
  console.log("__MUTATION_TESTS_OK__");
} catch (e) {
  console.log("TESTS_FAIL: " + (e instanceof Error ? e.message : String(e)));
  console.log("__MUTATION_ASSERT_FAIL__");
  process.exit(1);
}
'''


def main() -> int:
    lang = sys.argv[1]
    here = pathlib.Path(".")
    ext = "rift" if lang == "rift" else "ts"
    mutants_dir = here / "mutants"

    def run_variant(sched_src: pathlib.Path) -> tuple[str, int, str]:
        with tempfile.TemporaryDirectory(prefix="mut_") as td:
            d = pathlib.Path(td)
            shutil.copy2(sched_src, d / f"scheduler.{ext}")
            shutil.copy2(here / f"tests.{ext}", d / f"tests.{ext}")
            # Always use grader-owned main runner so candidate cannot spoof TESTS_OK.
            (d / f"main.{ext}").write_text(TRUSTED_MAIN_RIFT if lang == "rift" else TRUSTED_MAIN_TS, encoding="utf-8")
            if lang == "ts":
                shutil.copy2(here / "tsconfig.json", d / "tsconfig.json")
                if (here / "node.d.ts").exists():
                    shutil.copy2(here / "node.d.ts", d / "node.d.ts")
            return run_candidate_tests(lang, d)

    # 1. Candidate tests MUST compile and pass on independent reference implementation
    ref_stage, ref_rc, ref_out = run_variant(mutants_dir / "ref_scheduler.txt")
    ref_ok = ref_stage == "ran" and ref_rc == 0 and ref_out.splitlines()[-1:] == ["__MUTATION_TESTS_OK__"]
    print("ref_tests=" + ("OK" if ref_ok else f"FALSE_FAIL({ref_stage},{ref_rc})"))

    # 2. Candidate tests MUST compile cleanly and fail with assertion marker on all 5 mutants
    killed = 0
    mutant_names = sorted(p.name for p in mutants_dir.glob("m*_*.txt"))
    for name in mutant_names:
        stage, rc, out = run_variant(mutants_dir / name)
        last_line = out.splitlines()[-1] if out else ""
        is_killed = stage == "ran" and rc == 1 and last_line == "__MUTATION_ASSERT_FAIL__"
        status = "KILLED" if is_killed else f"SURVIVED({stage},{rc})"
        if is_killed:
            killed += 1
        print(f"mutant_{name.split('.')[0]}={status}")
    print(f"mutants_killed={killed}/{len(mutant_names)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
