import { Check } from "lucide-react";
import { useMemo, useState } from "react";
import { setPeq } from "../../infrastructure/ipc/tauri";
import Dropdown from "../../shared/components/Dropdown";
import { useToastStore } from "../../shared/state/toastStore";
import {
  type PeqPreset,
  useSettingsStore,
  validatePeqSettings,
} from "../settings/settingsStore";

export default function PeqPresetControls() {
  const {
    eqPreamp,
    peqBands,
    peqPresets,
    selectedPeqPresetName,
    setSelectedPeqPresetName,
    setEqPreamp,
    setEqMode,
    setPeqBands,
    addPeqPreset,
    removePeqPreset,
    selectedMeasurements,
    setSelectedMeasurements,
    selectedTargets,
    setSelectedTargets,
  } = useSettingsStore();
  const [savingPeqPreset, setSavingPeqPreset] = useState(false);
  const [peqPresetDraftName, setPeqPresetDraftName] = useState("");

  const selectedPresetExists = useMemo(
    () => peqPresets.some((p) => p.name === selectedPeqPresetName),
    [peqPresets, selectedPeqPresetName],
  );

  const selectedPresetValue = selectedPresetExists ? selectedPeqPresetName : "";

  const buildCurrentPreset = (name: string): PeqPreset => ({
    name,
    preamp: eqPreamp,
    bands: peqBands,
    selectedMeasurements,
    selectedTargets,
  });

  const handleLoadPreset = async (name: string) => {
    if (!name) {
      setSelectedPeqPresetName(name);
      return;
    }
    const preset = peqPresets.find((p) => p.name === name);
    if (!preset) return;

    // A8: validate the whole preset before mutating/persisting anything,
    // so a rejected preset cannot leave invalid bands in the store.
    const validationError = validatePeqSettings(preset.preamp, preset.bands);
    if (validationError) {
      console.error(validationError);
      useToastStore
        .getState()
        .addToast(`Failed to load PEQ preset. ${validationError}`, "error");
      return;
    }

    // Snapshot the confirmed settings so a backend rejection rolls back
    // exactly what this load changed (only if nothing newer replaced it).
    const confirmed = useSettingsStore.getState();
    const confirmedBands = confirmed.peqBands;
    const confirmedPreamp = confirmed.eqPreamp;
    const confirmedMode = confirmed.eqMode;
    const confirmedMeasurements = confirmed.selectedMeasurements;
    const confirmedTargets = confirmed.selectedTargets;
    const confirmedPresetName = confirmed.selectedPeqPresetName;

    setSelectedPeqPresetName(name);
    const bands = setPeqBands(preset.bands);
    setEqPreamp(preset.preamp);
    // The backend plays what it was sent last, so the mode follows.
    setEqMode("parametric");
    if (preset.selectedMeasurements) {
      setSelectedMeasurements(preset.selectedMeasurements);
    }
    if (preset.selectedTargets) {
      setSelectedTargets(preset.selectedTargets);
    }

    try {
      await setPeq(
        useSettingsStore.getState().eqEnabled,
        preset.preamp,
        bands.map((b) => ({
          enabled: b.enabled,
          filter_type: b.filterType,
          freq: b.freq,
          gain: b.gain,
          q: b.q,
        })),
      );
      useToastStore
        .getState()
        .addToast(`Loaded PEQ preset: ${name}`, "success");
    } catch (err) {
      console.error(err);
      const latest = useSettingsStore.getState();
      if (latest.peqBands === bands && latest.eqPreamp === preset.preamp) {
        useSettingsStore.setState({
          peqBands: confirmedBands,
          eqPreamp: confirmedPreamp,
          eqMode: confirmedMode,
          selectedMeasurements: confirmedMeasurements,
          selectedTargets: confirmedTargets,
          selectedPeqPresetName: confirmedPresetName,
        });
      }
      useToastStore.getState().addToast("Failed to load PEQ preset.", "error");
    }
  };

  const confirmSaveAsPeqPreset = () => {
    const trimmedName = peqPresetDraftName.trim();
    if (!trimmedName) return;
    addPeqPreset(buildCurrentPreset(trimmedName));
    setSavingPeqPreset(false);
    setPeqPresetDraftName("");
    useToastStore
      .getState()
      .addToast(`Saved PEQ preset: ${trimmedName}`, "success");
  };

  const handleSaveSelectedPreset = () => {
    if (!selectedPresetValue) return;
    addPeqPreset(buildCurrentPreset(selectedPresetValue));
    useToastStore
      .getState()
      .addToast(`Updated PEQ preset: ${selectedPresetValue}`, "success");
  };

  const handleDeletePreset = (name: string) => {
    removePeqPreset(name);
    useToastStore.getState().addToast(`Deleted PEQ preset: ${name}`, "success");
  };

  if (savingPeqPreset) {
    return (
      <>
        <input
          className="eq-save-input"
          type="text"
          autoFocus
          aria-label="Preset name"
          placeholder="Preset name…"
          value={peqPresetDraftName}
          maxLength={24}
          onChange={(e) => setPeqPresetDraftName(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") confirmSaveAsPeqPreset();
            if (e.key === "Escape") {
              e.preventDefault();
              setSavingPeqPreset(false);
            }
          }}
        />
        <button
          type="button"
          className="hm-quiet"
          onClick={confirmSaveAsPeqPreset}
          disabled={!peqPresetDraftName.trim()}
        >
          <Check size={15} />
          Save
        </button>
        <button
          type="button"
          className="hm-quiet"
          onClick={() => setSavingPeqPreset(false)}
        >
          Cancel
        </button>
      </>
    );
  }

  return (
    <>
      <Dropdown
        className="eq-preset-dropdown"
        ariaLabel="PEQ preset"
        value={selectedPresetValue}
        options={peqPresets.map((p) => ({ value: p.name, label: p.name }))}
        placeholder={
          peqPresets.length > 0 ? "Choose a preset" : "No presets yet"
        }
        disabled={peqPresets.length === 0}
        onChange={handleLoadPreset}
      />
      {selectedPresetValue && (
        <button
          type="button"
          className="hm-quiet"
          onClick={handleSaveSelectedPreset}
          title="Save changes to this preset"
        >
          Save
        </button>
      )}
      <button
        type="button"
        className="hm-quiet"
        onClick={() => {
          setPeqPresetDraftName(
            selectedPresetValue ? `${selectedPresetValue} Copy` : "",
          );
          setSavingPeqPreset(true);
        }}
        title="Save these filters as a new preset"
      >
        Save as new
      </button>
      {selectedPresetValue && (
        <button
          type="button"
          className="hm-quiet"
          onClick={() => handleDeletePreset(selectedPresetValue)}
          title="Delete this preset"
        >
          Delete
        </button>
      )}
    </>
  );
}
