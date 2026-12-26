import { Check, ChevronDown } from "lucide-react";
import {
  Fragment,
  type KeyboardEvent as ReactKeyboardEvent,
  useCallback,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { useDialogPortalOwner } from "./AccessibleDialog";
import { handleMenuNavigation } from "./menuKeyboard";
import { useAnchoredMenu } from "./useAnchoredMenu";
import "./Dropdown.css";

export interface DropdownOption {
  value: string;
  label: string;
  /** Options in a row with the same group get one heading. */
  group?: string;
}

interface DropdownProps {
  value: string;
  options: DropdownOption[];
  onChange: (value: string) => void;
  disabled?: boolean;
  placeholder?: string;
  className?: string;
  ariaLabel?: string;
}

export default function Dropdown({
  value,
  options,
  onChange,
  disabled = false,
  placeholder = "Select…",
  className,
  ariaLabel,
}: DropdownProps) {
  const dialogOwner = useDialogPortalOwner();
  const [open, setOpen] = useState(false);
  const closeMenu = useCallback(() => setOpen(false), []);
  const {
    rootRef: ref,
    triggerRef,
    menuRef,
    menuStyle,
  } = useAnchoredMenu({
    open,
    onClose: closeMenu,
    matchTriggerWidth: true,
  });
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const selected = options.find((o) => o.value === value);
  const selectedIndex = Math.max(
    0,
    options.findIndex((option) => option.value === value),
  );

  const focusOption = (index: number) => {
    optionRefs.current[index]?.focus();
  };

  const openAndFocus = (index: number) => {
    setOpen(true);
    requestAnimationFrame(() => focusOption(index));
  };

  const handleTriggerKeyDown = (
    event: ReactKeyboardEvent<HTMLButtonElement>,
  ) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      openAndFocus(
        event.key === "ArrowDown" ? selectedIndex : options.length - 1,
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

  return (
    <div
      className={`settings-dropdown${className ? ` ${className}` : ""}`}
      ref={ref}
    >
      <button
        ref={triggerRef}
        type="button"
        className="settings-dropdown-trigger"
        disabled={disabled}
        onClick={() => setOpen((o) => !o)}
        onKeyDown={handleTriggerKeyDown}
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-label={ariaLabel}
      >
        <span>{selected?.label ?? placeholder}</span>
        <ChevronDown
          size={14}
          className={`settings-dropdown-chevron${open ? " open" : ""}`}
        />
      </button>
      {open &&
        !disabled &&
        createPortal(
          <div
            ref={menuRef}
            className={`settings-dropdown ${className || ""}`}
            data-dialog-owner={dialogOwner}
            style={menuStyle}
          >
            <div
              className="settings-dropdown-menu"
              role="listbox"
              style={{ pointerEvents: "auto" }}
            >
              {options.map((opt, index) => (
                <Fragment key={opt.value}>
                  {opt.group && opt.group !== options[index - 1]?.group && (
                    <div className="settings-dropdown-group" aria-hidden="true">
                      {opt.group}
                    </div>
                  )}
                  <button
                    ref={(element) => {
                      optionRefs.current[index] = element;
                    }}
                    type="button"
                    role="option"
                    aria-selected={opt.value === value}
                    className={`settings-dropdown-item${opt.value === value ? " selected" : ""}`}
                    tabIndex={index === selectedIndex ? 0 : -1}
                    onKeyDown={(event) => handleOptionKeyDown(event, index)}
                    onClick={() => {
                      onChange(opt.value);
                      setOpen(false);
                    }}
                  >
                    <span>{opt.label}</span>
                    {opt.value === value && (
                      <Check size={14} className="settings-dropdown-check" />
                    )}
                  </button>
                </Fragment>
              ))}
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
}
