import React from "react";
import { useTranslation } from "react-i18next";
import { Slider } from "../ui/Slider";
import { ToggleSwitch } from "../ui/ToggleSwitch";
import { useSettings } from "../../hooks/useSettings";

interface HandsfreeSilenceProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
  disabled?: boolean;
}

export const HandsfreeSilence: React.FC<HandsfreeSilenceProps> = React.memo(
  ({ descriptionMode = "tooltip", grouped = false, disabled = false }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, resetSetting, isUpdating } =
      useSettings();

    const enabled = getSetting("handsfree_silence_enabled") ?? false;

    return (
      <>
        <ToggleSwitch
          checked={enabled}
          onChange={(value) =>
            updateSetting("handsfree_silence_enabled", value)
          }
          isUpdating={isUpdating("handsfree_silence_enabled")}
          disabled={disabled}
          label={t("settings.handsfree.silence.label")}
          description={t("settings.handsfree.silence.description")}
          descriptionMode={descriptionMode}
          grouped={grouped}
        />
        {enabled && (
          <Slider
            value={getSetting("handsfree_silence_secs") ?? 3}
            onChange={(value) => updateSetting("handsfree_silence_secs", value)}
            onReset={() => resetSetting("handsfree_silence_secs")}
            isResetting={isUpdating("handsfree_silence_secs")}
            disabled={disabled}
            min={3}
            max={30}
            step={1}
            label={t("settings.handsfree.silenceSecs.title")}
            description={t("settings.handsfree.silenceSecs.description")}
            descriptionMode={descriptionMode}
            grouped={grouped}
            formatValue={(value) => `${value} s`}
          />
        )}
      </>
    );
  },
);
