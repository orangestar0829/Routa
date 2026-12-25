import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { syncResolvedLanguage } from "../i18n";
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
