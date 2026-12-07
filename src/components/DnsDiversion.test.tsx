import { render, fireEvent, screen, waitFor } from "@testing-library/react";
import { DnsDiversion } from "./DnsDiversion";
import type { Model, RuntimeStatus } from "../bindings";

const model = { exits:[], listeners:[], manual_nodes:[], subscriptions:[], settings:{} } as unknown as Model;
const save = vi.fn();
const view = (m = model, status?: RuntimeStatus) => render(
  <DnsDiversion model={m} status={status} busy={false} save={save} describeError={String}/>);

it("does not describe saved toggles as active after an unconfirmed stop", () => {
  view(model, { core:"Running", last_apply:{ StopUnconfirmed:{ error:"timeout" } } } as RuntimeStatus);
  expect(screen.getByText("已保存，未确认生效")).toBeInTheDocument();
  expect(screen.queryByText("已关闭")).not.toBeInTheDocument();
});

it("defaults to off and requires a supported exit before enabling", async () => {
  view(); fireEvent.click(screen.getByRole("button", {name:"配置 DNS 分流"}));
  fireEvent.click(screen.getByText("启用 DNS 分流")); fireEvent.click(screen.getByRole("button", {name:"保存"}));
  expect(await screen.findByText("请选择支持的固定节点或代理链出口")).toBeInTheDocument();
  expect(save).not.toHaveBeenCalled();
});
it("can turn off an already configured missing exit without changing the saved node", async () => {
  const profile = {enabled:true, proxy_exit:"old",proxy_doh:"https://1.1.1.1/dns-query",
    direct_dns:"8.8.8.8", bootstrap_dns:"8.8.8.8", direct_suffixes:["example.org"],direct_geosite_cn:false};
  save.mockResolvedValue({Reloaded:{cut:0,uncut:0,failed_listeners:[]}});
  view({...model,settings:{...model.settings,dns_protection:profile}});
  fireEvent.click(screen.getByRole("button",{name:"配置 DNS 分流"}));
  fireEvent.click(screen.getByText("启用 DNS 分流"));
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(() => expect(save).toHaveBeenCalledWith({...profile,enabled:false}));
});
