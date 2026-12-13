import React from "react";
import { useTranslation } from "react-i18next";
import { useSettings } from "@/hooks/useSettings";
import { SettingsGroup } from "@/components/ui/SettingsGroup";
import { ToggleSwitch } from "@/components/ui/ToggleSwitch";

/** Hands-free dictation: listen all the time, send with the mic's mute button. */
export const HandsfreeSettings: React.FC = () => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, isUpdating } = useSettings();

  return (
    <SettingsGroup title={t("settings.handsfree.title")}>
      <ToggleSwitch
        checked={getSetting("handsfree_enabled") ?? false}
        onChange={(value) => updateSetting("handsfree_enabled", value)}
        isUpdating={isUpdating("handsfree_enabled")}
        label={t("settings.handsfree.enabled.label")}
        description={t("settings.handsfree.enabled.description")}
        descriptionMode="tooltip"
        grouped={true}
      />
    </SettingsGroup>
  );
};
