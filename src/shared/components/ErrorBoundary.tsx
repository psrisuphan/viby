import { Component, type ErrorInfo, type ReactNode } from "react";

interface ErrorBoundaryProps {
  children: ReactNode;
  /** Names the failed area in the console. */
  area: string;
  fallback: (retry: () => void) => ReactNode;
  /** A change while the fallback is shown renders the children again. */
  resetKey?: string;
}

interface ErrorBoundaryState {
  failed: boolean;
}

export default class ErrorBoundary extends Component<
  ErrorBoundaryProps,
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { failed: false };

  static getDerivedStateFromError(): ErrorBoundaryState {
    return { failed: true };
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    console.error(
      `Rendering failed in ${this.props.area}:`,
      error,
      info.componentStack,
    );
  }

  componentDidUpdate(
    previousProps: ErrorBoundaryProps,
    previousState: ErrorBoundaryState,
  ) {
    // Only an already shown fallback resets. Navigating into a broken view
    // changes the key and fails in the same update, and must not loop.
    if (
      previousState.failed &&
      this.state.failed &&
      previousProps.resetKey !== this.props.resetKey
    ) {
      this.retry();
    }
  }

  retry = () => this.setState({ failed: false });

  render() {
    return this.state.failed
      ? this.props.fallback(this.retry)
      : this.props.children;
  }
}
