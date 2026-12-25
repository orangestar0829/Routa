import type { ReactNode } from "react";
import { Button, Modal, Typography } from "@douyinfe/semi-ui-19";
import { useTranslation } from "react-i18next";
import { InlineAlert, modalFixedProps } from "./Primitives";

export function ConfirmDeleteModal({
  visible,
  title,
  text,
  warningNote,
  errorText,
  confirmLabel,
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
  const { t } = useTranslation("common");
  return (
    <Modal
      {...modalFixedProps("delete")}
      visible={visible}
      title={title ?? t("confirmDelete.title")}
      onCancel={loading ? undefined : onCancel}
      width={440}
      footer={
        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
          <Button disabled={loading} onClick={onCancel}>
            {t("confirmDelete.cancel")}
          </Button>
          <Button
            theme="solid"
            type={danger ? "danger" : "primary"}
            disabled={disabled}
            loading={loading}
            onClick={() => void onConfirm()}
          >
            {confirmLabel ?? t("confirmDelete.confirm")}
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
