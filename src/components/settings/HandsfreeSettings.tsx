import React from "react";
import { useTranslation } from "react-i18next";
import { useSettings } from "@/hooks/useSettings";
import { SettingsGroup } from "@/components/ui/SettingsGroup";
import { Slider } from "@/components/ui/Slider";
import { ToggleSwitch } from "@/components/ui/ToggleSwitch";

/** Hands-free dictation: listen all the time, send with mute or after silence. */
export const HandsfreeSettings: React.FC = () => {
  const { t } = useTranslation();
  const { getSetting, updateSetting, resetSetting, isUpdating } = useSettings();

  const enabled = getSetting("handsfree_enabled") ?? false;
  const silenceEnabled = getSetting("handsfree_silence_enabled") ?? false;
  const silenceSecs = getSetting("handsfree_silence_secs") ?? 3;

  return (
    <SettingsGroup title={t("settings.handsfree.title")}>
      <ToggleSwitch
        checked={enabled}
        onChange={(value) => updateSetting("handsfree_enabled", value)}
        isUpdating={isUpdating("handsfree_enabled")}
        label={t("settings.handsfree.enabled.label")}
        description={t("settings.handsfree.enabled.description")}
        descriptionMode="tooltip"
        grouped={true}
      />
      <ToggleSwitch
        checked={silenceEnabled}
        onChange={(value) => updateSetting("handsfree_silence_enabled", value)}
        isUpdating={isUpdating("handsfree_silence_enabled")}
        disabled={!enabled}
        label={t("settings.handsfree.silence.label")}
        description={t("settings.handsfree.silence.description")}
        descriptionMode="tooltip"
        grouped={true}
      />
      {silenceEnabled && (
        <Slider
          value={silenceSecs}
          onChange={(value) => updateSetting("handsfree_silence_secs", value)}
          onReset={() => resetSetting("handsfree_silence_secs")}
          isResetting={isUpdating("handsfree_silence_secs")}
          disabled={!enabled}
          min={3}
          max={30}
          step={1}
          label={t("settings.handsfree.silenceSecs.title")}
          description={t("settings.handsfree.silenceSecs.description")}
          descriptionMode="tooltip"
          grouped={true}
          formatValue={(v) => `${v} s`}
        />
      )}
    </SettingsGroup>
  );
};
