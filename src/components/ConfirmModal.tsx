import type { ReactNode } from "react";
import { Button, Modal, Typography } from "@douyinfe/semi-ui-19";
import { InlineAlert, modalFixedProps } from "./Primitives";

export function ConfirmDeleteModal({
  visible,
  title = "确认删除",
  text,
  warningNote,
  errorText,
  confirmLabel = "删除",
  danger = true,
  loading = false,
  disabled = false,
  onConfirm,
  onCancel,
}: {
  visible: boolean;
  title?: string;
  text: string;
  warningNote?: ReactNode;
  errorText?: string | null;
  confirmLabel?: string;
  danger?: boolean;
  loading?: boolean;
  disabled?: boolean;
  onConfirm: () => void | Promise<void>;
  onCancel: () => void;
}) {
  return (
    <Modal
      {...modalFixedProps("delete")}
      visible={visible}
      title={title}
      onCancel={loading ? undefined : onCancel}
      width={440}
      footer={
        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <Button disabled={loading} onClick={onCancel}>
            取消
          </Button>
          <Button
            theme="solid"
            type={danger ? "danger" : "primary"}
            disabled={disabled}
            loading={loading}
            onClick={() => void onConfirm()}
          >
            {confirmLabel}
          </Button>
        </div>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        <Typography.Text style={{ lineHeight: 1.65 }}>{text}</Typography.Text>
        {warningNote && <InlineAlert type="warning" description={warningNote} />}
        {errorText && <InlineAlert type="danger" description={errorText} />}
      </div>
    </Modal>
  );
}
