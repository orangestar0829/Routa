import { useEffect, useMemo, useState } from "react";
import { Toast } from "@douyinfe/semi-ui-19";
import { useNavigate, useSearchParams } from "react-router-dom";
import type { Listener, ManualNode, NodeGroup, NodeRef } from "../bindings";
import { errorMessage, useDeleteManualNode, useDeleteNodeGroup, useModel } from "../api/client";
import { desktopApi, useDesktopMutation } from "../api/desktop";
import { useApplyResult } from "../components/ApplyResultSnackbar";
import { ConfirmDeleteModal } from "../components/ConfirmModal";
import { ListenerFormModal, newListener } from "./ListenersPage";
import {
  BatchYamlModal,
  ManualNodeModal,
  manualNodeUsages,
  NodeGroupModal,
  nodeGroupUsages,
  TailscaleModal,
  type DeleteTarget,
  type NodeModalCallbacks,
} from "./nodes/shared";
import { ProxyChainModal } from "./nodes/ProxyChainModal";
import { SchemeGlowGrid } from "./nodes/SchemeGlowGrid";

export function NodesPage() {
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const { data: model } = useModel();
  const deleteManualNode = useDeleteManualNode();
  const deleteNodeGroup = useDeleteNodeGroup();
  const desktopMut = useDesktopMutation((fn: () => Promise<unknown>) => fn());
  const { showError } = useApplyResult();
  const listeners = useMemo(() => (model?.listeners ?? []), [model]);

  const subParam = searchParams.get("sub");
  const [showBackToSubs, setShowBackToSubs] = useState(() => Boolean(subParam));

  useEffect(() => {
    if (subParam) {
      setShowBackToSubs(true);
    }
  }, [subParam]);

  const [manualModal, setManualModal] = useState<{
    open: boolean;
    node: ManualNode | null;
  }>({ open: false, node: null });
  const [tsModal, setTsModal] = useState<{
    open: boolean;
    node: ManualNode | null;
  }>({ open: false, node: null });
  const [groupModal, setGroupModal] = useState<{
    open: boolean;
    group: NodeGroup | null;
  }>({ open: false, group: null });
  const [chainModal, setChainModal] = useState<{ node: ManualNode | null } | null>(null);
  const [batchOpen, setBatchOpen] = useState(false);
  const [deletingTarget, setDeletingTarget] = useState<DeleteTarget | null>(null);
  const [creatingProxy, setCreatingProxy] = useState<{
    listener: Listener;
    initialNode: NodeRef;
  } | null>(null);

  const deletingUsages = useMemo(() => {
    if (!deletingTarget || !model) return [];
    return deletingTarget.kind === "node"
      ? manualNodeUsages(model, deletingTarget.node)
      : nodeGroupUsages(model, deletingTarget.group.id);
  }, [deletingTarget, model]);

  const blockingChains = deletingTarget?.kind === "node" ? (model?.manual_nodes ?? [])
    .filter((n) => "Chain" in n.kind && n.kind.Chain.hops.some(
      (hop) => "manual_id" in hop && hop.manual_id === deletingTarget.node.id))
    .map((n) => n.name) : [];

  const handleConfirmDelete = async () => {
    if (!deletingTarget || blockingChains.length) return;
    try {
      if (deletingTarget.kind === "node") {
        const name = deletingTarget.node.name;
        await deleteManualNode.mutateAsync(deletingTarget.node.id);
        setDeletingTarget(null);
        Toast.success({
          content: `已删除节点「${name}」`,
          duration: 1.6,
          showClose: false,
        });
      } else {
        const name = deletingTarget.group.name;
        await deleteNodeGroup.mutateAsync(deletingTarget.group.id);
        setDeletingTarget(null);
        Toast.success({
          content: `已删除分组「${name}」`,
          duration: 1.6,
          showClose: false,
        });
      }
    } catch {
      // mutation hooks handle error feedback
    }
  };

  const callbacks: NodeModalCallbacks = {
    showBackToSubs,
    onBackToSubs: () => navigate("/subscriptions"),
    onNewChain: () => setChainModal({ node: null }),
    onNewManual: () => setManualModal({ open: true, node: null }),
    onNewTailscale: () => setTsModal({ open: true, node: null }),
    onImportYaml: () => setBatchOpen(true),
    onNewGroup: () => setGroupModal({ open: true, group: null }),
    onSelectSystemNode: (node) => {
      void desktopMut
        .mutateAsync(() => desktopApi.selectNode(node.ref))
        .then(() => {
          Toast.success({
            content: `已将「${node.name}」设为系统代理节点`,
            duration: 1.6,
            showClose: false,
          });
        })
        .catch((e) => showError(errorMessage(e)));
    },
    onCreateProxyFromNode: (node) =>
      setCreatingProxy({
        listener: { ...newListener(listeners), name: node.name },
        initialNode: node.ref,
      }),
    onEditChain: (node) => setChainModal({ node }),
    onEditManual: (node) => setManualModal({ open: true, node }),
    onEditTailscale: (node) => setTsModal({ open: true, node }),
    onEditGroup: (group) => setGroupModal({ open: true, group }),
    onRequestDeleteNode: (node) => setDeletingTarget({ kind: "node", node }),
    onRequestDeleteGroup: (group) => setDeletingTarget({ kind: "group", group }),
  };

  return (
    <div
      style={{
        position: "relative",
        height: "100%",
        minHeight: 0,
        display: "flex",
        flexDirection: "column",
      }}
    >
      <SchemeGlowGrid
        {...callbacks}
        subFilter={subParam}
        onClearSubFilter={() => {
          if (searchParams.has("sub")) setSearchParams({});
        }}
      />

      {chainModal && <ProxyChainModal node={chainModal.node} onClose={() => setChainModal(null)} />}
      {manualModal.open && (
        <ManualNodeModal
          node={manualModal.node}
          onClose={() => setManualModal({ open: false, node: null })}
        />
      )}
      {tsModal.open && (
        <TailscaleModal
          node={tsModal.node}
          onClose={() => setTsModal({ open: false, node: null })}
        />
      )}
      {groupModal.open && (
        <NodeGroupModal
          group={groupModal.group}
          onClose={() => setGroupModal({ open: false, group: null })}
        />
      )}
      {batchOpen && <BatchYamlModal onClose={() => setBatchOpen(false)} />}
      <ConfirmDeleteModal
        visible={deletingTarget !== null}
        title={deletingTarget?.kind === "group" ? "删除分组" : "删除节点"}
        text={
          deletingTarget?.kind === "group"
            ? `确定删除分组「${deletingTarget.group.name}」吗？组内节点本身不会被删除。`
            : `确定删除节点「${deletingTarget?.node.name ?? ""}」吗？`
        }
        warningNote={
          blockingChains.length > 0
            ? `请先编辑代理链「${blockingChains.join("」、「")}」，移除或替换该跳点后再删除。`
            : deletingUsages.length > 0
            ? `当前正被 ${deletingUsages.join("、")} 使用，删除后相关配置将变为节点缺失状态。`
            : undefined
        }
        disabled={blockingChains.length > 0}
        loading={deleteManualNode.isPending || deleteNodeGroup.isPending}
        onCancel={() => setDeletingTarget(null)}
        onConfirm={handleConfirmDelete}
      />
      {creatingProxy && (
        <ListenerFormModal
          listener={creatingProxy.listener}
          initialNode={creatingProxy.initialNode}
          onClose={() => setCreatingProxy(null)}
        />
      )}
    </div>
  );
}
