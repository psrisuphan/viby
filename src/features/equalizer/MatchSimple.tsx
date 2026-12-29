import { FileUp, Info, Loader2, Search } from "lucide-react";
import { type ReactNode, useEffect, useId, useRef, useState } from "react";
import AutoEqSmoothingSelect from "./AutoEqSmoothingSelect";
import MatchGraph, { MatchLegend } from "./MatchGraph";
import { describeChange, getMatchCurves } from "./matchCurves";
import {
  getDefaultSound,
  getSoundKind,
  getSoundLabel,
  getSoundStyle,
  getSoundsFor,
  type HeadphoneKind,
} from "./soundStyles";
import { useEqResponse } from "./useEqResponse";
import type { EqualizerEngine } from "./useEqualizerEngine";
import {
  getDeviceCurveName,
  MAX_RESULTS,
  matchesSearch,
  useHeadphoneDatabase,
} from "./useHeadphoneDatabase";

type Step = 1 | 2 | 3;

const KINDS: { value: HeadphoneKind; label: string; icon: ReactNode }[] = [
  {
    value: "ie",
    label: "In-ear",
    icon: (
      <svg viewBox="0 0 44 44" aria-hidden="true">
        <path d="M17 8a8 8 0 0 0-8 8c0 4 3 7 6 7v12a2.5 2.5 0 0 0 5 0V11a3 3 0 0 0-3-3ZM27 8a8 8 0 0 1 8 8c0 4-3 7-6 7v12a2.5 2.5 0 0 1-5 0V11a3 3 0 0 1 3-3Z" />
      </svg>
    ),
  },
  {
    value: "oe",
    label: "Over-ear",
    icon: (
      <svg viewBox="0 0 44 44" aria-hidden="true">
        <path d="M8 26v-4a14 14 0 0 1 28 0v4" />
        <rect x="5" y="24" width="8" height="13" rx="3.5" />
        <rect x="31" y="24" width="8" height="13" rx="3.5" />
      </svg>
    ),
  },
];

function StepHeading({ children }: { children: ReactNode }) {
  const ref = useRef<HTMLHeadingElement>(null);
  // The button that led here is gone, so move the reader to the new step.
  useEffect(() => ref.current?.focus({ preventScroll: true }), []);
  return (
    <h2 ref={ref} tabIndex={-1}>
      {children}
    </h2>
  );
}

function PickHeadphones({
  engine,
  onPicked,
}: {
  engine: EqualizerEngine;
  onPicked: () => void;
}) {
  const [query, setQuery] = useState("");
  const database = useHeadphoneDatabase(true);
  const search = query.trim();
  const saved = engine.measurements.filter(({ name }) =>
    matchesSearch(name, search),
  );
  const savedNames = new Set(engine.measurements.map(({ name }) => name));
  const found = database
    .search(search)
    .filter((device) => !savedNames.has(getDeviceCurveName(device)));
  const needsList = database.downloaded === false;
  const busy = database.importingId !== null;

  return (
    <>
      <div className="hm-middle">
        <StepHeading>Which headphones do you use?</StepHeading>
        {needsList && (
          <div className="hm-download">
            <p className="hm-dim">
              Viby needs a list of headphone measurements first. It's a one-time
              16 MB download, and then it works offline.
            </p>
            {database.isDownloading ? (
              <div className="hm-progress">
                <progress
                  aria-label="Downloading the headphone list"
                  value={database.progress}
                />
                <span>{Math.round(database.progress * 100)}%</span>
              </div>
            ) : (
              <button
                type="button"
                className="hm-main"
                onClick={database.download}
              >
                Get the headphone list
              </button>
            )}
          </div>
        )}
        {(!needsList || savedNames.size > 0) && (
          <label className="hm-search">
            <Search size={19} aria-hidden="true" />
            <input
              type="text"
              aria-label="Search headphones"
              placeholder={
                needsList
                  ? "Search the ones you've used"
                  : "Type a brand or model"
              }
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          </label>
        )}
        {engine.curveLoadError && (
          <p className="hm-alert" role="alert">
            {engine.curveLoadError}
            <button
              type="button"
              className="hm-quiet"
              onClick={() => void engine.reloadCurves()}
            >
              Retry
            </button>
          </p>
        )}
        {database.loadFailed && (
          <p className="hm-alert" role="alert">
            Couldn't open the headphone list.
            <button
              type="button"
              className="hm-quiet"
              onClick={() => void database.retry()}
            >
              Retry
            </button>
          </p>
        )}
        <div className="hm-results">
          {saved.length > 0 && (
            <>
              <h3>Used before</h3>
              {saved.map(({ name }) => (
                <button
                  type="button"
                  key={name}
                  disabled={busy}
                  onClick={() => {
                    engine.selectMeasurement(name);
                    onPicked();
                  }}
                >
                  <b>{name}</b>
                </button>
              ))}
            </>
          )}
          {found.length > 0 && (
            <>
              <h3 role="status">
                {found.length > MAX_RESULTS
                  ? `First ${MAX_RESULTS} of ${found.length} matches. Type more to narrow the list.`
                  : "From the headphone list"}
              </h3>
              {found.slice(0, MAX_RESULTS).map((device) => (
                <button
                  type="button"
                  key={device.id}
                  disabled={busy}
                  onClick={async () => {
                    const curve = await database.importDevice(device);
                    if (!curve) return;
                    engine.addMeasurement(curve);
                    onPicked();
                  }}
                >
                  <b>
                    {device.brand} {device.name}
                  </b>
                  <span className="hm-dim">
                    {database.importingId === device.id
                      ? "Getting it…"
                      : `Measured by ${device.source}`}
                  </span>
                </button>
              ))}
            </>
          )}
          {database.loadingDevices && (
            <p className="hm-dim" role="status">
              <Loader2 className="animate-spin" size={16} /> Opening the
              headphone list…
            </p>
          )}
          {search !== "" &&
            !database.loadingDevices &&
            saved.length + found.length === 0 && (
              <p className="hm-dim" role="status">
                Nothing found. Try just the brand, or part of the model name.
              </p>
            )}
        </div>
      </div>
      <div className="hm-foot">
        <p className="hm-dim">
          Not in the list? You can use a measurement file (.txt or .csv).
        </p>
        <button
          type="button"
          className="hm-quiet"
          onClick={async () => {
            if (await engine.handleImportMeasurement()) onPicked();
          }}
        >
          <FileUp size={16} />
          Choose a file
        </button>
      </div>
    </>
  );
}

function Meters({ values }: { values: [number, number, number] }) {
  return (
    <span className="hm-meters">
      {["Bass", "Vocals", "Treble"].map((name, i) => (
        <span className="hm-meter" key={name}>
          <span>{name}</span>
          <span role="img" aria-label={`${values[i]} of 5`}>
            {[1, 2, 3, 4, 5].map((level) => (
              <i
                key={level}
                className={level <= values[i] ? "is-filled" : ""}
              />
            ))}
          </span>
        </span>
      ))}
    </span>
  );
}

function PickSound({
  engine,
  kind,
  onKind,
  onMatch,
}: {
  engine: EqualizerEngine;
  kind: HeadphoneKind | null;
  onKind: (kind: HeadphoneKind) => void;
  onMatch: () => void;
}) {
  const smoothingHelpId = useId();
  const names = engine.targets.map(({ name }) => name);
  const selected = engine.selectedTargetCurve?.name;
  const sounds = kind ? getSoundsFor(kind, names, selected) : [];
  const ready = !!kind && !!selected && sounds.includes(selected);

  let title = "One thing left";
  let hint = "Choose In-ear or Over-ear.";
  if (engine.matchError) {
    title = "That didn't work";
    hint = engine.matchError;
  } else if (ready) {
    title = "Ready";
    hint =
      sounds.length > 1 && getSoundStyle(selected)
        ? "Not sure? Balanced suits most music, and you can switch later."
        : "You can change this later.";
  } else if (kind) {
    hint = "Choose a sound.";
  }

  return (
    <>
      <div className="hm-scroll">
        <StepHeading>What kind are they?</StepHeading>
        <div className="hm-kinds" role="radiogroup" aria-label="Headphone kind">
          {KINDS.map(({ value, label, icon }) => (
            <label key={value}>
              <input
                type="radio"
                name="headphone-kind"
                checked={kind === value}
                onChange={() => {
                  onKind(value);
                  // Keep the user's own target unless it is for the other kind.
                  if (
                    !selected ||
                    !getSoundsFor(value, names).includes(selected)
                  )
                    engine.selectTarget(getDefaultSound(value, names) ?? null);
                }}
              />
              {icon}
              {label}
            </label>
          ))}
        </div>
        {kind && (
          <>
            <div className="hm-second">
              <h2>How should they sound?</h2>
              <button
                type="button"
                className="hm-quiet"
                title="A .txt or .csv file"
                disabled={engine.autoEqRunning}
                onClick={async () => {
                  if (await engine.handleImportTarget()) onKind(kind);
                }}
              >
                <FileUp size={16} />
                Use your own target
              </button>
            </div>
            <div className="hm-cards" role="radiogroup" aria-label="Sound">
              {sounds.map((name) => {
                const style = getSoundStyle(name);
                return (
                  <label key={name}>
                    <input
                      type="radio"
                      name="headphone-sound"
                      checked={selected === name}
                      onChange={() => {
                        // A custom target may not say which kind it is for.
                        onKind(kind);
                        engine.selectTarget(name);
                      }}
                    />
                    <b>{getSoundLabel(name)}</b>
                    <small>{style?.description ?? "Your own target."}</small>
                    {style && <Meters values={style.meters} />}
                    {style && <em>{name}</em>}
                  </label>
                );
              })}
            </div>
            {sounds.length === 0 && (
              <p className="hm-alert" role="alert">
                {engine.curveLoadError ?? "No sounds to choose from yet."}
                <button
                  type="button"
                  className="hm-quiet"
                  onClick={() => void engine.reloadCurves()}
                >
                  Retry
                </button>
              </p>
            )}
          </>
        )}
      </div>
      <div className="hm-simple-smoothing">
        <span>Smoothing</span>
        <span className="hm-smoothing-help">
          <button
            type="button"
            aria-label="About smoothing"
            aria-describedby={smoothingHelpId}
          >
            <Info size={15} aria-hidden="true" />
          </button>
          <span id={smoothingHelpId} role="tooltip">
            Smoothing reduces how much AutoEQ corrects narrow peaks in the
            measurement. Choose the preset for your headphone type, or leave it
            off. Smoothing is available with Standard detail.
          </span>
        </span>
        <AutoEqSmoothingSelect engine={engine} />
      </div>
      <div className="hm-foot">
        <p role="status">
          <b>{title}</b>
          <span className="hm-dim">{hint}</span>
        </p>
        <button
          type="button"
          className="hm-main"
          disabled={!ready || engine.autoEqRunning}
          onClick={onMatch}
        >
          {engine.autoEqRunning ? "Matching…" : "Match my headphones"}
        </button>
      </div>
    </>
  );
}

function Listen({
  engine,
  match,
  kind,
  onTry,
  onUndo,
  onDone,
}: {
  engine: EqualizerEngine;
  match: NonNullable<EqualizerEngine["headphoneMatch"]>;
  kind: HeadphoneKind | null;
  onTry: (target: string) => void;
  onUndo: () => void;
  onDone: () => void;
}) {
  const { responseDb, error } = useEqResponse({
    mode: "parametric",
    bands: match.bands,
  });
  const measurement = engine.measurements.find(
    ({ name }) => name === match.measurement,
  );
  const target = engine.targets.find(({ name }) => name === match.target);
  const curves = getMatchCurves(measurement, target, responseDb);
  const sounds = kind
    ? getSoundsFor(
        kind,
        engine.targets.map(({ name }) => name),
        match.target,
      )
    : [];
  const isBefore = engine.listening === "before";

  let title = "Saved";
  let hint = "Viby will keep using this.";
  if (engine.matchError) {
    title = "That sound didn't work";
    hint = engine.matchError;
  } else if (engine.autoEqRunning) {
    title = "Matching…";
    hint = "You'll hear the new sound in a moment.";
  } else if (!engine.eqEnabled) {
    title = "Saved, but the equalizer is off";
    hint = "Turn it on to hear the match.";
  } else if (isBefore) {
    title = "You're hearing the original sound";
    hint = "Switch to After to hear the match.";
  }

  return (
    <>
      <StepHeading>Your headphones are matched</StepHeading>
      <p className="hm-dim">{describeChange(responseDb)}</p>
      <div className="hm-listen">
        <fieldset className="hm-segments" aria-label="Listen to">
          {(["before", "after"] as const).map((value) => (
            <button
              type="button"
              key={value}
              className={`hm-listen--${value}`}
              aria-pressed={engine.listening === value}
              disabled={!engine.eqEnabled || engine.autoEqRunning}
              onClick={() => engine.listenTo(value)}
            >
              {value === "before" ? "Before" : "After"}
            </button>
          ))}
        </fieldset>
        <MatchLegend
          curves={curves}
          targetLabel={
            getSoundStyle(match.target)
              ? `${getSoundLabel(match.target)} target`
              : match.target
          }
        />
        <span className="hm-dim hm-push">
          Closer to the dashed line is better.
        </span>
      </div>
      <MatchGraph
        curves={curves}
        difference
        plain
        emphasis={engine.listening}
        error={error}
      />
      {sounds.length > 1 && (
        <div className="hm-others">
          <span className="hm-dim">Try another sound</span>
          {sounds.map((name) => (
            <button
              type="button"
              key={name}
              aria-pressed={match.target === name}
              disabled={engine.autoEqRunning}
              onClick={() => {
                if (name !== match.target) onTry(name);
              }}
            >
              {getSoundLabel(name)}
            </button>
          ))}
        </div>
      )}
      <div className={`hm-foot${engine.eqEnabled ? "" : " is-warning"}`}>
        <p role="status">
          <b>{title}</b>
          <span className="hm-dim">{hint}</span>
        </p>
        <button
          type="button"
          className="hm-quiet"
          disabled={engine.autoEqRunning}
          onClick={onUndo}
        >
          Undo
        </button>
        {engine.eqEnabled ? (
          <button type="button" className="hm-main" onClick={onDone}>
            Done
          </button>
        ) : (
          <button
            type="button"
            className="hm-main"
            onClick={() => engine.handleEnabled(true)}
          >
            Turn on
          </button>
        )}
      </div>
    </>
  );
}

/** Three steps: pick the headphones, pick a sound, listen. */
export default function MatchSimple({
  engine,
  onDone,
}: {
  engine: EqualizerEngine;
  onDone: () => void;
}) {
  const {
    headphoneMatch,
    isMatched,
    selectedMeasurementCurve: headphones,
    selectedTargetCurve: target,
  } = engine;
  const matchIsSelected =
    isMatched &&
    headphones?.name === headphoneMatch?.measurement &&
    target?.name === headphoneMatch?.target;

  const [chosenStep, setChosenStep] = useState<Step | null>(null);
  const [chosenKind, setChosenKind] = useState<HeadphoneKind | null>(null);
  const targetKind = target ? getSoundKind(target.name) : "other";
  const kind = chosenKind ?? (targetKind === "other" ? null : targetKind);

  // Curves load after this opens, so start from what is already chosen.
  let step: Step = chosenStep ?? (matchIsSelected ? 3 : headphones ? 2 : 1);
  if (step === 3 && !isMatched) step = 2;
  if (step === 2 && !headphones) step = 1;

  const match = async (targetName?: string) => {
    const wanted = targetName
      ? engine.targets.find(({ name }) => name === targetName)
      : target;
    const outcome = await engine.matchHeadphones(headphones, wanted);
    if (outcome === "matched") setChosenStep(3);
    // The old match still plays, so keep showing it as the chosen sound.
    else if (outcome === "failed" && targetName && headphoneMatch)
      engine.selectTarget(headphoneMatch.target);
  };

  const steps: { label: string; detail: string; available: boolean }[] = [
    {
      label: "1. Your headphones",
      detail: headphones?.name ?? "",
      available: true,
    },
    {
      label: "2. Your sound",
      detail: !headphones
        ? "Pick your headphones first"
        : kind && target
          ? getSoundLabel(target.name)
          : "",
      available: !!headphones,
    },
    {
      label: "3. Listen",
      detail: matchIsSelected || step === 3 ? "" : "Finish step 2 first",
      available: matchIsSelected || step === 3,
    },
  ];

  return (
    <div className="hm-simple">
      <nav className="hm-steps" aria-label="Steps">
        {steps.map(({ label, detail, available }, i) => (
          <button
            type="button"
            key={label}
            className={i + 1 <= step ? "is-reached" : ""}
            aria-current={step === i + 1 ? "step" : undefined}
            disabled={!available || engine.autoEqRunning}
            onClick={() => {
              engine.listenTo("after");
              setChosenStep((i + 1) as Step);
            }}
          >
            <b>{label}</b>
            <small title={detail}>{detail}</small>
          </button>
        ))}
      </nav>
      <div className="hm-step" key={step}>
        {step === 1 && (
          <PickHeadphones engine={engine} onPicked={() => setChosenStep(2)} />
        )}
        {step === 2 && (
          <PickSound
            engine={engine}
            kind={kind}
            onKind={setChosenKind}
            onMatch={() => void match()}
          />
        )}
        {step === 3 && headphoneMatch && (
          <Listen
            engine={engine}
            match={headphoneMatch}
            kind={kind}
            onTry={(name) => void match(name)}
            onUndo={() => {
              engine.undoMatch();
              setChosenStep(2);
            }}
            onDone={onDone}
          />
        )}
      </div>
    </div>
  );
}
