import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useDialogPortalOwner } from "./AccessibleDialog";
import { handleMenuNavigation } from "./menuKeyboard";
import "./ContextMenu.css";

export interface ContextMenuItem {
  label: string;
  icon?: React.ReactNode;
  onClick: () => void;
  isDanger?: boolean;
}

interface ContextMenuProps {
  x: number;
  y: number;
  items: ContextMenuItem[];
  onClose: () => void;
  returnFocusTo?: HTMLElement;
  ariaLabel?: string;
}

export default function ContextMenu({
  x,
  y,
  items,
  onClose,
  returnFocusTo,
  ariaLabel = "Song actions",
}: ContextMenuProps) {
  const dialogOwner = useDialogPortalOwner();
  const menuRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  // Playback can insert or remove actions while a keyboard menu is open.
  // Keep focus on the same command, or the first item if it disappeared.
  const [activeLabel, setActiveLabel] = useState(items[0]?.label);
  const activeIndex = Math.max(
    0,
    items.findIndex((item) => item.label === activeLabel),
  );
  const focusedLabel = items[activeIndex]?.label;
  useLayoutEffect(() => {
    if (focusedLabel) itemRefs.current[activeIndex]?.focus();
  }, [activeIndex, focusedLabel]);

  const focusItem = (index: number) => {
    itemRefs.current[index]?.focus();
  };

  // Close when clicking outside
  useEffect(() => {
    const handleClick = (e: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onClose();
      }
    };

    // Close on escape
    const handleKeydown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
        window.requestAnimationFrame(() => {
          if (returnFocusTo?.isConnected) returnFocusTo.focus();
        });
      }
    };

    // Use pointerdown instead of click to capture mouse, touch, and pen earlier.
    document.addEventListener("pointerdown", handleClick);
    document.addEventListener("keydown", handleKeydown);

    return () => {
      document.removeEventListener("pointerdown", handleClick);
      document.removeEventListener("keydown", handleKeydown);
    };
  }, [onClose, returnFocusTo]);

  // Prevent menu from going off-screen
  const [style, setStyle] = useState({ top: y, left: x, opacity: 0 });

  useEffect(() => {
    if (menuRef.current && items.length) {
      const rect = menuRef.current.getBoundingClientRect();
      const viewportWidth = window.innerWidth;
      const viewportHeight = window.innerHeight;

      let safeX = x;
      let safeY = y;

      if (x + rect.width > viewportWidth) {
        safeX = viewportWidth - rect.width - 8;
      }

      if (y + rect.height > viewportHeight) {
        safeY = viewportHeight - rect.height - 8;
      }

      setStyle({ top: safeY, left: safeX, opacity: 1 });
    }
  }, [x, y, items.length]);

  return createPortal(
    <div
      className="context-menu glass-panel"
      ref={menuRef}
      data-dialog-owner={dialogOwner}
      role="menu"
      aria-label={ariaLabel}
      onKeyDown={(event) =>
        handleMenuNavigation(event, activeIndex, items.length, focusItem)
      }
      style={{
        position: "fixed",
        top: style.top,
        left: style.left,
        opacity: style.opacity,
        zIndex: 9999,
      }}
    >
      {items.map((item, idx) => (
        <button
          key={item.label}
          ref={(element) => {
            itemRefs.current[idx] = element;
          }}
          className={`context-menu-item ${item.isDanger ? "danger" : ""}`}
          type="button"
          role="menuitem"
          tabIndex={activeIndex === idx ? 0 : -1}
          onFocus={() => setActiveLabel(item.label)}
          onClick={(e) => {
            e.stopPropagation();
            if (returnFocusTo?.isConnected) {
              returnFocusTo.focus({ preventScroll: true });
            }
            try {
              item.onClick();
            } finally {
              onClose();
            }
          }}
        >
          {item.icon && <span className="context-menu-icon">{item.icon}</span>}
          <span>{item.label}</span>
        </button>
      ))}
    </div>,
    document.body,
  );
}
