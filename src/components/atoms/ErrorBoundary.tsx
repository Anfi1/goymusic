import React, { Component, ErrorInfo, ReactNode } from 'react';
import { AlertCircle, RefreshCw } from 'lucide-react';
import { useT } from '../../i18n';

function ErrorFallback({
  message,
  fallbackStyle,
  onReset,
}: {
  message?: string;
  fallbackStyle?: React.CSSProperties;
  onReset: () => void;
}) {
  const t = useT();
  return (
    <div style={{
      height: '100%',
      display: 'flex',
      flexDirection: 'column',
      alignItems: 'center',
      justifyContent: 'center',
      gap: '1.5rem',
      padding: '2rem',
      textAlign: 'center',
      color: 'var(--danger)',
      background: 'var(--bg-base)',
      ...fallbackStyle
    }}>
      <AlertCircle size={64} />
      <div>
        <h2 style={{ fontSize: '1.5rem', marginBottom: '0.5rem' }}>{t('Something went wrong')}</h2>
        <p style={{ opacity: 0.8, maxWidth: '400px', margin: '0 auto', color: 'var(--text-main)' }}>
          {message || t('An unexpected UI error occurred.')}
        </p>
      </div>
      <button
        onClick={onReset}
        style={{
          padding: '0.75rem 1.5rem',
          backgroundColor: 'var(--bg-raised)',
          border: 'none',
          borderRadius: '12px',
          color: 'var(--text-main)',
          cursor: 'pointer',
          display: 'flex',
          alignItems: 'center',
          gap: '0.5rem',
          fontWeight: 600,
          boxShadow: '0 4px 12px rgba(0,0,0,0.3)'
        }}
      >
        <RefreshCw size={18} />
        {t('Reload Application')}
      </button>
    </div>
  );
}

interface Props {
  children?: ReactNode;
  fallbackStyle?: React.CSSProperties;
  onReset?: () => void;
}

interface State {
  hasError: boolean;
  error: Error | null;
}

export class ErrorBoundary extends Component<Props, State> {
  public state: State = {
    hasError: false,
    error: null
  };

  public static getDerivedStateFromError(error: Error): State {
    return { hasError: true, error };
  }

  public componentDidCatch(error: Error, errorInfo: ErrorInfo) {
    console.error('Uncaught error:', error, errorInfo);
  }

  private handleReset = () => {
    if (this.props.onReset) {
      this.props.onReset();
    } else {
      window.location.reload();
    }
  };

  public render() {
    if (this.state.hasError) {
      return (
        <ErrorFallback
          message={this.state.error?.message}
          fallbackStyle={this.props.fallbackStyle}
          onReset={this.handleReset}
        />
      );
    }

    return this.props.children;
  }
}
