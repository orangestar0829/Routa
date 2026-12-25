import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { ProxyChainModal } from "./ProxyChainModal";
import type { ManualNode, Model, NodeRef } from "../../bindings";
import { canBeChainHop, chainProblem } from "../../lib/proxyChain";

const nodes: ManualNode[] = ["A","B","C"].map((name) => ({
  id:name, name, groups:[], kind:{ Proxy:{raw:{ name,type:"socks5",server:"localhost",port:8888 } } },
}));
const chain: ManualNode = { id:"stable-id",name:"ABC",groups:[],kind:{Chain:{hops:nodes.map((n)=>({manual_id:n.id}))}} };
const model = { manual_nodes:[...nodes,chain],subscriptions:[] } as unknown as Model;
const save = vi.fn();
vi.mock("../../api/client", () => ({
  useModel: () => ({ data:model }), useSaveManualNode: () => ({ mutateAsync:save, isPending:false }),
  errorMessage:String, isValidationError:()=>false, validationText:String,
}));
vi.mock("../../components/NodePickerModal", () => ({
  NodePickerModal: ({ accepts, onPick }: { accepts:(m:Model,r:NodeRef)=>boolean; onPick:(r:NodeRef)=>void }) =>
    <>{model.manual_nodes.filter((n)=>accepts(model,{manual_id:n.id})).map((n) =>
      <button key={n.id} onClick={()=>onPick({manual_id:n.id})}>选 {n.name}</button>)}</>,
}));
it("preserves the chain ID when reordering, and cannot select a nested chain or duplicate a hop", async () => {
  const close = vi.fn();
  render(<ProxyChainModal node={chain} onClose={close}/>);
  fireEvent.click(screen.getByRole("button",{name:"上移第 3 跳"}));
  expect(screen.getByLabelText("链路预览")).toHaveTextContent("A → C → B");
  fireEvent.click(screen.getByRole("button",{name:"选择第 1 跳"}));
  expect(screen.queryByText("选 ABC")).toBeNull();
  fireEvent.click(screen.getByText("选 C"));
  expect(screen.getByRole("button",{name:"保存"})).toBeDisabled();
  fireEvent.click(screen.getByRole("button",{name:"选择第 1 跳"}));
  fireEvent.click(screen.getByText("选 A"));
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(()=>expect(close).toHaveBeenCalled());
  expect(save.mock.calls[0][0]).toEqual({...chain,kind:{Chain:{hops:["A","C","B"].map(manual_id=>({manual_id}))}}});
});
it("does not admit non-TCP, duplicate or unavailable hops", () => {
  const m = {...model, manual_nodes:[...model.manual_nodes, { ...nodes[0], id:"udp", kind:{Proxy:{raw:{type:"hysteria2",server:"localhost",port:443}}}}]} as Model;
  expect(canBeChainHop(m,{manual_id:"udp"})).toBe(false);
  expect(canBeChainHop(m,{manual_id:"stable-id"})).toBe(false);
  expect(chainProblem(m,{hops:[{manual_id:"A"},{manual_id:"A"}]})).toMatch(/重复/);
  expect(chainProblem(m,{hops:[{manual_id:"A"},{manual_id:"gone"}]})).toMatch(/不可用/);
});
