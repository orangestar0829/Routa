import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { syncResolvedLanguage } from "../i18n";
import type { Model, PortRule } from "../bindings";
import { sameRuleAction, targetUnavailable } from "../lib/sharedRouting";
import { setDetectedPlatform } from "../lib/processRule";
import { RuleFields } from "./SharedRuleFields";

it("keeps localized listener controls and normalizes the value that will be saved", async () => {
  const onChange = vi.fn();
  const rule = { matcher: "DomainSuffix", value: "", action: "Direct" } as const;
  await syncResolvedLanguage("EnUs");
  try {
    render(<RuleFields rule={rule} providers={[]} onChange={onChange} />);
    expect(screen.getByLabelText("Match type")).toBeInTheDocument();
    expect(screen.getByLabelText("Action")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Match value"), { target: { value: " example.test " } });
    expect(onChange).toHaveBeenLastCalledWith({ ...rule, value: "example.test" });
  } finally {
    cleanup();
    await syncResolvedLanguage("ZhCn");
  }
});


it("shows named targets, retains default reject policy, and warns before direct fallback", async () => {
  await syncResolvedLanguage("EnUs");
  const target = { Target: { target: { manual_id: "demo-node" } } } as const;
  const rule: PortRule = { matcher: "DomainKeyword", value: "example", action: target };
  const direct = { Target: { ...target.Target, unavailable: "Direct" as const } };
  const model = { subscriptions: [], node_groups: [], manual_nodes: [{ id: "demo-node", name: "Local fixture" }] } as unknown as Model;
  try {
    const view = render(<RuleFields rule={rule} providers={[]} model={model} onChange={vi.fn()} />);
    expect(screen.getByLabelText("When proxy is unavailable")).toBeInTheDocument();
    expect(screen.queryByText("Traffic goes directly if the selected target is unavailable.")).toBeNull();
    expect(targetUnavailable(target)).toBe("Reject");
    expect(sameRuleAction(target, { Target: { ...target.Target, unavailable: "Reject" } })).toBe(true);
    expect(sameRuleAction(target, direct)).toBe(false);
    view.rerender(<RuleFields rule={{ ...rule, action: direct }} providers={[]} model={model} onChange={vi.fn()} />);
    expect(screen.getByText("Traffic goes directly if the selected target is unavailable.")).toBeInTheDocument();
  } finally {
    cleanup();
    await syncResolvedLanguage("ZhCn");
  }
});

it("uses a Unix process example on Linux", async () => {
  setDetectedPlatform("linux");
  try {
    render(<RuleFields rule={{ matcher: "ProcessPath", value: "", action: "Reject" }} providers={[]} onChange={vi.fn()} />);
    expect(screen.getByPlaceholderText("/usr/bin/curl")).toBeInTheDocument();
  } finally {
    cleanup();
    setDetectedPlatform(undefined);
  }
});
