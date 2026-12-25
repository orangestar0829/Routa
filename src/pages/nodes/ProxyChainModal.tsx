import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, Input, Modal } from "@douyinfe/semi-ui-19";
import { errorMessage, isValidationError, useModel, useSaveManualNode, validationText } from "../../api/client";
import type { ManualNode, NodeRef } from "../../bindings";
import { NodePickerModal } from "../../components/NodePickerModal";
import { modalFixedProps } from "../../components/Primitives";
import { canBeChainHop, chainProblem, hopRole, MAX_CHAIN_HOPS, MIN_CHAIN_HOPS } from "../../lib/proxyChain";
import { nodeLabel } from "../../lib/refs";

export function ProxyChainModal({ node, onClose }: { node: ManualNode | null; onClose: () => void }) {
  const { t } = useTranslation("nodes");
  const { t: commonT } = useTranslation("common");
  const { data: model } = useModel();
  const save = useSaveManualNode({ errorFeedback: "local" });
  const [id] = useState(() => node?.id ?? crypto.randomUUID());
  const [name, setName] = useState(node?.name ?? "");
  const [rows, setRows] = useState(() => {
    const refs: (NodeRef | null)[] = node && "Chain" in node.kind ? node.kind.Chain.hops : [null, null];
    return refs.map((ref, key) => ({ ref, key }));
  });
  const nextKey = useRef(rows.length);
  const [picker, setPicker] = useState<number | null>(null);
  const [error, setError] = useState("");
  const hops = rows.flatMap((r) => r.ref ? [r.ref] : []);
  const problem = model && hops.length === rows.length ? chainProblem(model, { hops }) : undefined;
  const canSave = model && !!name.trim() && hops.length === rows.length && !problem;
  const move = (i: number, by: number) => setRows((old) => {
    const copy = [...old]; [copy[i], copy[i+by]] = [copy[i+by], copy[i]]; return copy;
  });
  const submit = async () => {
    if (!canSave || save.isPending) return;
    setError("");
    try {
      await save.mutateAsync({ id, name: name.trim(), groups: [], kind: { Chain: { hops } } });
      onClose();
    } catch (e) {
      setError(isValidationError(e) ? validationText(e.errors) : errorMessage(e));
    }
  };
  const editing = rows.find((r) => r.key === picker);
  return <>
    <Modal visible title={node ? t("chain.edit") : t("chain.create")} onCancel={save.isPending ? undefined : onClose}
      {...modalFixedProps("md")} footer={<><Button disabled={save.isPending} onClick={onClose}>{commonT("actions.cancel")}</Button>
        <Button theme="solid" type="primary" disabled={!canSave || save.isPending} onClick={() => void submit()}>{commonT("actions.save")}</Button></>}>
      <p>{t("chain.description")}</p>
      <Input aria-label={t("chain.label")} placeholder={t("chain.label")} value={name} disabled={save.isPending} onChange={setName} />
      <p aria-label={t("chain.preview")}>{rows.map(({ ref }, i) => model && ref ? nodeLabel(model, ref) : t("chain.pending", { index: i + 1 })).join(" → ")}</p>
      {rows.map((r, i) => <div key={r.key} style={{ display:"flex", gap:8, marginBottom:8, alignItems:"center" }}>
        <span>{hopRole(i,rows.length)}</span>
        <Button aria-label={t("chain.selectHop", { index: i + 1 })} disabled={save.isPending} onClick={() => setPicker(r.key)}>
          {r.ref && model ? nodeLabel(model,r.ref) : t("chain.selectHop", { index: i + 1 })}</Button>
        <Button aria-label={t("chain.moveUp", { index: i + 1 })} disabled={save.isPending || !i} onClick={() => move(i,-1)}>{commonT("routingEditor.moveUp")}</Button>
        <Button aria-label={t("chain.moveDown", { index: i + 1 })} disabled={save.isPending || i+1===rows.length} onClick={() => move(i,1)}>{commonT("routingEditor.moveDown")}</Button>
        <Button aria-label={t("chain.removeHop", { index: i + 1 })} disabled={save.isPending || rows.length<=MIN_CHAIN_HOPS} onClick={() => setRows(rows.filter((v)=>v.key!==r.key))}>{commonT("routingEditor.removeRule")}</Button>
      </div>)}
      <Button disabled={save.isPending || rows.length >= MAX_CHAIN_HOPS} onClick={() => setRows([...rows,{ key:nextKey.current++,ref:null }])}>{t("chain.addHop")}</Button>
      {(problem || error) && <p role="alert">{problem || error}</p>}
    </Modal>
    {editing && <NodePickerModal visible nested title={t("chain.pickTcp")} value={editing.ref} accepts={canBeChainHop} onCancel={() => setPicker(null)}
      onPick={(ref) => { setRows(rows.map((r) => r.key === picker ? { ...r, ref } : r)); setPicker(null); }} />}
  </>;
}
