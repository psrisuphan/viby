import { Check, ChevronDown } from "lucide-react";
import {
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  useCallback,
  useId,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { useDialogPortalOwner } from "./AccessibleDialog";
import CustomScrollbar from "./CustomScrollbar";
import { handleMenuNavigation } from "./menuKeyboard";
import { useAnchoredMenu } from "./useAnchoredMenu";
import "./MultiSelectDropdown.css";

export interface MultiSelectOption {
  value: string;
  label: string;
}

interface MultiSelectDropdownProps {
  label: string;
  options: readonly MultiSelectOption[];
  values: readonly string[];
  onChange: (values: string[]) => void;
  icon?: ReactNode;
  title?: string;
  menuTitle?: string;
  clearLabel?: string;
  disabled?: boolean;
}

export default function MultiSelectDropdown({
  label,
  options,
  values,
  onChange,
  icon,
  title,
  menuTitle = label,
  clearLabel = "Clear all",
  disabled = false,
}: MultiSelectDropdownProps) {
  const dialogOwner = useDialogPortalOwner();
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const listRef = useRef<HTMLDivElement>(null);
  const listboxId = useId();
  const closeMenu = useCallback(() => setOpen(false), []);
  const { rootRef, triggerRef, menuRef, menuStyle } = useAnchoredMenu({
    open,
    onClose: closeMenu,
    placement: "right",
    gap: 6,
    gutter: 12,
  });

  const firstSelectedIndex = options.findIndex((option) =>
    values.includes(option.value),
  );
  const initialFocusIndex = Math.max(0, firstSelectedIndex);
  const tabbableIndex =
    options.length === 0 ? 0 : Math.min(activeIndex, options.length - 1);

  const focusOption = (index: number) => {
    setActiveIndex(index);
    optionRefs.current[index]?.focus();
  };

  const openAndFocus = (index: number) => {
    setActiveIndex(index);
    setOpen(true);
    requestAnimationFrame(() => {
      optionRefs.current[index]?.focus();
    });
  };

  const handleTriggerKeyDown = (
    event: ReactKeyboardEvent<HTMLButtonElement>,
  ) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      openAndFocus(
        event.key === "ArrowDown"
          ? initialFocusIndex
          : Math.max(0, options.length - 1),
      );
    }
  };

  const handleOptionKeyDown = (
    event: ReactKeyboardEvent<HTMLButtonElement>,
    index: number,
  ) => {
    if (event.key === "Escape") {
      event.preventDefault();
      setOpen(false);
      triggerRef.current?.focus();
      return;
    }
    handleMenuNavigation(event, index, options.length, focusOption);
  };

  const toggle = (value: string) => {
    onChange(
      values.includes(value)
        ? values.filter((candidate) => candidate !== value)
        : [...values, value],
    );
  };

  const selectedCount = values.length;

  return (
    <div className="multi-select-dropdown" ref={rootRef}>
      <button
        ref={triggerRef}
        type="button"
        className={`multi-select-dropdown-trigger${selectedCount > 0 ? " multi-select-dropdown-trigger--active" : ""}`}
        disabled={disabled}
        title={title}
        onClick={() => {
          setActiveIndex(initialFocusIndex);
          setOpen((current) => !current);
        }}
        onKeyDown={handleTriggerKeyDown}
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-controls={open ? listboxId : undefined}
      >
        {icon}
        <span>{label}</span>
        {selectedCount > 0 && (
          <span className="multi-select-dropdown-count">{selectedCount}</span>
        )}
        <ChevronDown
          size={11}
          className={`multi-select-dropdown-chevron${open ? " open" : ""}`}
        />
      </button>

      {open &&
        !disabled &&
        createPortal(
          <div
            ref={menuRef}
            className="multi-select-dropdown-menu"
            style={menuStyle}
            data-dialog-owner={dialogOwner}
          >
            <div className="multi-select-dropdown-header">
              <span className="multi-select-dropdown-title">{menuTitle}</span>
              {selectedCount > 0 && (
                <button
                  type="button"
                  className="multi-select-dropdown-clear"
                  onClick={() => onChange([])}
                >
                  {clearLabel}
                </button>
              )}
            </div>
            <div className="multi-select-dropdown-list-wrapper scrollbar-host">
              <div
                ref={listRef}
                className="multi-select-dropdown-list"
                id={listboxId}
                role="listbox"
                aria-multiselectable="true"
                aria-label={menuTitle}
              >
                {options.map((option, index) => {
                  const isSelected = values.includes(option.value);
                  return (
                    <button
                      ref={(element) => {
                        optionRefs.current[index] = element;
                      }}
                      type="button"
                      key={option.value}
                      role="option"
                      aria-selected={isSelected}
                      tabIndex={index === tabbableIndex ? 0 : -1}
                      className={`multi-select-dropdown-option${isSelected ? " selected" : ""}`}
                      onFocus={() => setActiveIndex(index)}
                      onKeyDown={(event) => handleOptionKeyDown(event, index)}
                      onClick={() => toggle(option.value)}
                    >
                      <span className="multi-select-dropdown-option-check">
                        {isSelected && <Check size={11} />}
                      </span>
                      <span className="multi-select-dropdown-option-label">
                        {option.label}
                      </span>
                    </button>
                  );
                })}
              </div>
              <CustomScrollbar scrollRef={listRef} />
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
}
