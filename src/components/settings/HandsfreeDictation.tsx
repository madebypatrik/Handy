import React from "react";
import { useTranslation } from "react-i18next";
import { ToggleSwitch } from "../ui/ToggleSwitch";
import { useSettings } from "../../hooks/useSettings";

interface HandsfreeDictationProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
}

export const HandsfreeDictation: React.FC<HandsfreeDictationProps> = React.memo(
  ({ descriptionMode = "tooltip", grouped = false }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, isUpdating } = useSettings();

    return (
      <ToggleSwitch
        checked={getSetting("handsfree_enabled") ?? false}
        onChange={(enabled) => updateSetting("handsfree_enabled", enabled)}
        isUpdating={isUpdating("handsfree_enabled")}
        label={t("settings.handsfree.enabled.label")}
        description={t("settings.handsfree.enabled.description")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      />
    );
  },
);
