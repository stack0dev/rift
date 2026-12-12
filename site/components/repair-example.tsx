"use client";

import React, { useState } from "react";
import IconArrowRight from "@tabler/icons-react/icons/IconArrowRight";
import IconCheck from "@tabler/icons-react/icons/IconCheck";
import IconAlertCircle from "@tabler/icons-react/icons/IconAlertCircle";
import IconCode from "@tabler/icons-react/icons/IconCode";
import { Cmd, Tone } from "@/components/terminal";

const steps = [
  {
    title: "Find the error",
    text: "An agent adds a print call. The function must declare that it can write output.",
    icon: IconAlertCircle,
    status: "EFF001",
    output: <><Cmd>rift check --json .</Cmd><Tone tone="err">report.rift:5:3</Tone>{"\n"}`print` uses effect `io`, which `show` does not declare</>,
  },
  {
    title: "Inspect the repair",
    text: "Rift returns an edit with the error. It tells the agent exactly where to add the declaration.",
    icon: IconCode,
    status: "Proposed edit",
    output: <><Tone tone="dim">diagnostics[0].repairs[0].edits[0]</Tone>{"\n"}{"{ \"file\": \"./report.rift\", \"line\": 3, \"column\": 34,\n  \"text\": \"\\neffects { io }\" }"}</>,
  },
  {
    title: "Apply and check",
    text: "The agent can apply this repair by error ID with rift_fix. From the terminal, rift fix applies unambiguous repairs.",
    icon: IconCheck,
    status: "Checked",
    output: <><Cmd>rift fix .</Cmd>1 repair(s) applied, 0 error(s) remaining{"\n"}<Tone tone="ok">report.rift:5:3: applied [EFF001]</Tone></>,
  },
];

export function RepairExample() {
  const [step, setStep] = useState(0);
  const { icon: Icon, status, output } = steps[step];
  return (
    <div className="repair">
      <div className="repair-steps" role="group" aria-label="Example repair steps">
        {steps.map(({ title, text }, i) => (
          <button key={title} type="button" aria-pressed={step === i} onClick={() => setStep(i)}>
            <span className="step-number">0{i + 1}</span>
            <span><strong>{title}</strong><span>{text}</span></span>
            <IconArrowRight size={19} aria-hidden />
          </button>
        ))}
      </div>
      <div className="repair-editor" data-step={step}>
        <div className="editor-heading">
          <span>report.rift</span>
          <span className="editor-state"><Icon size={16} aria-hidden /> {status}</span>
        </div>
        <pre aria-label="Rift source"><code>
          <span><b>module</b> report</span>
          <span>{" "}</span>
          <span><b>function</b> show(total: <i>I64</i>) -&gt; <i>Unit</i></span>
          {step > 0 && <span className="repair-line">effects {"{ io }"}</span>}
          <span>{"{"}</span>
          <span className="print-line">{"  "}print(<em>"Total: "</em> + text_of_int(total))</span>
          <span>{"}"}</span>
        </code></pre>
        <pre className="repair-output" aria-live="polite">{output}</pre>
      </div>
    </div>
  );
}
