import { render, fireEvent, screen, waitFor } from "@testing-library/react";
import { DnsDiversion } from "./DnsDiversion";
import type { DnsProtection, Model, RuntimeStatus } from "../bindings";

const model = { exits:[], listeners:[], manual_nodes:[], subscriptions:[], settings:{} } as unknown as Model;
const save = vi.fn();
const view = (m = model, status?: RuntimeStatus) => render(
  <DnsDiversion model={m} status={status} busy={false} save={save} describeError={String}/>);

beforeEach(() => save.mockReset());

it("keeps never-configured DNS off after an unrelated listener apply failure", () => {
  view(model, {core:"Running", last_apply:{FailedKeptPrevious:{error:"listener busy"}}} as RuntimeStatus);
  expect(screen.getByText("已关闭")).toBeInTheDocument();
  expect(screen.queryByText("已保存，未确认生效")).not.toBeInTheDocument();
});

it("does not claim an unconfirmed DNS switch-off took effect even after reopening settings", async () => {
  const profile = {enabled:true, proxy_exit:"old", proxy_doh:"https://1.1.1.1/dns-query",
    direct_dns:"8.8.8.8", bootstrap_dns:"8.8.8.8", direct_suffixes:[], direct_geosite_cn:false, tun_fake_ip:false} satisfies DnsProtection;
  const outcome = {StopUnconfirmed:{error:"timeout"}};
  save.mockResolvedValue(outcome);
  const settings = view({...model, settings:{...model.settings, dns_protection:profile}});
  fireEvent.click(screen.getByRole("button",{name:"配置 DNS 分流"}));
  fireEvent.click(screen.getByText("启用 DNS 分流"));
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await screen.findByText("配置已保存，但内核未确认应用；请检查内核状态后重试。");
  expect(save).toHaveBeenCalledWith({...profile, enabled:false});
  settings.unmount();

  view({...model, settings:{...model.settings, dns_protection:{...profile, enabled:false}}},
    {core:"Running", last_apply:outcome} as RuntimeStatus);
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
    direct_dns:"8.8.8.8", bootstrap_dns:"8.8.8.8", direct_suffixes:["example.org"],direct_geosite_cn:false,tun_fake_ip:false};
  save.mockResolvedValue({Reloaded:{cut:0,uncut:0,failed_listeners:[]}});
  view({...model,settings:{...model.settings,dns_protection:profile}});
  fireEvent.click(screen.getByRole("button",{name:"配置 DNS 分流"}));
  fireEvent.click(screen.getByText("启用 DNS 分流"));
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(() => expect(save).toHaveBeenCalledWith({...profile,enabled:false}));
});

it("distinguishes automatic TUN from an ordinary-port profile and honors system DNS", () => {
  const profile = {enabled:true, proxy_exit:"old",proxy_doh:"https://1.1.1.1/dns-query",
    direct_dns:"8.8.8.8",bootstrap_dns:"8.8.8.8",direct_suffixes:[],direct_geosite_cn:false,tun_fake_ip:true};
  view({...model,settings:{...model.settings,dns_mode:"System",dns_protection:profile}},
    {tun_mode:"Auto"} as RuntimeStatus);
  expect(screen.getByText("TUN 正在使用其原有 DNS 设置")).toBeInTheDocument();
});
