import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { commands, type Model } from "../bindings";
import { SharedRoutingPage } from "./SharedRouting";
vi.mock("../bindings", () => ({ commands:{getModel:vi.fn(),getStatus:vi.fn(),saveSharedRouting:vi.fn()} }));
function setup(initial: Partial<Model> = {}) {
  let current={listeners:[], subscriptions:[], manual_nodes:[], node_groups:[], ...initial} as Model;
  vi.mocked(commands.getModel).mockImplementation(async()=>current);
  vi.mocked(commands.saveSharedRouting).mockImplementation(async(rules,providers)=>{
    current={...current, shared_rules:rules, shared_rule_providers:providers};
    return {status:"ok",data:{NotRunning:{error:"not running"}}};
  });
  return render(<QueryClientProvider client={new QueryClient({defaultOptions:{queries:{retry:false}}})}><SharedRoutingPage/></QueryClientProvider>);
}
const click=(name:string)=>fireEvent.click(screen.getByRole("button",{name}));
beforeEach(()=>{vi.clearAllMocks();Range.prototype.getBoundingClientRect ??= () => new DOMRect();});
it("applies ordered presets once, only after explicit save",async()=>{
  setup();await waitFor(()=>expect(screen.getByRole("button",{name:"中国大陆直连"})).toBeEnabled());
  click("中国大陆直连");click("中国大陆直连");expect(commands.saveSharedRouting).not.toHaveBeenCalled();
  click("保存并应用");await waitFor(()=>expect(commands.saveSharedRouting).toHaveBeenCalledWith([
    {enabled:true,matcher:"Geosite",value:"cn",action:"Direct"}, {enabled:true,matcher:"Geoip",value:"CN",action:"Direct"}
  ],[]));
  await waitFor(()=>expect(screen.getByRole("button",{name:"保存并应用"})).toBeDisabled());
});
it("keeps existing custom settings when adding a preset and supports undo",async()=>{
  setup({shared_rules:[{enabled:false,matcher:"Geoip",value:"CN",action:"Reject"}]});
  await screen.findByText("阻断");click("中国大陆直连");expect(screen.getByText("GEOSITE · cn")).toBeInTheDocument();
  expect(screen.getByText(/保留了已有的同类规则/)).toBeInTheDocument();
  click("还原更改");expect(screen.queryByText("GEOSITE · cn")).toBeNull();expect(screen.getByText("阻断")).toBeInTheDocument();
});
it("prevents deleting a provider referenced by a local port",async()=>{
  setup({listeners:[{routing:{rules:[{matcher:"RuleSet",value:"sites",action:"Proxy"}],unmatched:"Direct"}} as Model["listeners"][number]],
    shared_rule_providers:[{name:"sites",url:"https://example.com/list?token=secret",interval:3600,behavior:"Domain",format:"Yaml"}]});
  click("规则集");await screen.findByText("sites");expect(screen.getByText("example.com")).toBeInTheDocument();expect(screen.queryByText(/token=secret/)).toBeNull();expect(screen.getByRole("button",{name:"删除"})).toBeDisabled();
});


it("keeps the rule editor locked until the saved model is confirmed", async()=>{
  const rule={matcher:"Domain",value:"one.example.test",enabled:false,action:"Reject"} as const;
  setup({shared_rules:[rule]});
  const toggle=await screen.findByRole("switch",{name:"启用第 1 条规则"});
  fireEvent.click(toggle);
  let confirm!: (m:Model)=>void;
  const deferred=new Promise<Model>(resolve=>{confirm=resolve;});
  vi.mocked(commands.getModel).mockImplementation(()=>deferred);
  click("保存并应用");
  await waitFor(()=>expect(commands.getModel).toHaveBeenCalledTimes(2));
  expect(screen.getByRole("button",{name:"中国大陆直连"})).toBeDisabled();
  expect(screen.getByRole("button",{name:"还原更改"})).toBeDisabled();
  await act(async()=>confirm({listeners:[],shared_rules:[{...rule,enabled:true}],shared_rule_providers:[]} as unknown as Model));
  await waitFor(()=>expect(screen.getByRole("button",{name:"中国大陆直连"})).toBeEnabled());
  expect(screen.getByRole("button",{name:"保存并应用"})).toBeDisabled();
});
