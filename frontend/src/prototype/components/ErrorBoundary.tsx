import { Component, type ErrorInfo, type ReactNode } from "react";

interface Props {
  children: ReactNode;
}

interface State {
  hasError: boolean;
  message: string;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { hasError: false, message: "" };

  static getDerivedStateFromError(error: Error): State {
    return { hasError: true, message: error.message || "Unexpected rendering error" };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error("Statusboard UI ErrorBoundary caught:", error, info.componentStack);
  }

  render() {
    if (this.state.hasError) {
      return (
        <div
          className="flex h-screen w-screen items-center justify-center p-6"
          style={{ backgroundColor: "var(--bg-canvas)", color: "var(--text-primary)" }}
        >
          <div className="max-w-md rounded-2xl p-6 surface-card">
            <h1 className="text-[16px] font-semibold">Statusboard UI recovered from an error</h1>
            <p className="mt-2 text-[13px]" style={{ color: "var(--text-secondary)" }}>
              {this.state.message}
            </p>
            <button
              type="button"
              onClick={() => this.setState({ hasError: false, message: "" })}
              className="mt-4 rounded-lg px-4 py-1.5 text-[13px] font-medium text-white"
              style={{ backgroundColor: "var(--accent)" }}
            >
              Reload View
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}
