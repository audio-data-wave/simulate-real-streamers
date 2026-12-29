import React, { useState, useEffect, useRef, useCallback } from 'react';
import Ansi from 'ansi-to-react';
import {
  Terminal,
  ChevronUp,
  ChevronDown,
  Trash2,
  X,
  Download,
  Copy,
  Check,
  ArrowUpToLine,
  ArrowDownToLine,
  RefreshCw,
} from 'lucide-react';
import { AudioStreamer } from '../../audio-streamers/types';

interface LogEntry {
  id: string;
  msg: string;
}

export interface TerminalDrawerProps {
  audioStreamer: AudioStreamer | null;
  containerStatus?: string;
  onClose: () => void;
}

// Regex to strip Docker daemon RFC3339 timestamps if still emitted by backend
const DOCKER_TIMESTAMP_REGEX = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z\s*/;
const MAX_LOG_LINES = 1000;
const ANSI_STRIP_REGEX = /\x1b\[[0-9;]*[a-zA-Z]/g;

export const TerminalDrawer: React.FC<TerminalDrawerProps> = ({
  audioStreamer,
  containerStatus,
  onClose,
}) => {
  const [isExpanded, setIsExpanded] = useState(true);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [connectionStatus, setConnectionStatus] = useState<'connecting' | 'connected' | 'disconnected'>('disconnected');
  const [isAutoScroll, setIsAutoScroll] = useState(true);
  const [unreadCount, setUnreadCount] = useState(0);
  const [copiedLineId, setCopiedLineId] = useState<string | null>(null);

  // Incremented to open a new stream for the same streamer
  const [streamAttempt, setStreamAttempt] = useState(0);

  const eventSourceRef = useRef<EventSource | null>(null);
  const terminalBodyRef = useRef<HTMLDivElement>(null);
  const isAutoScrollRef = useRef(true);

  // Keep ref synchronized with state to avoid stale closure lookups
  isAutoScrollRef.current = isAutoScroll;

  // Handles auto-scroll only if user is docked at the bottom
  useEffect(() => {
    if (!isExpanded || !terminalBodyRef.current) return;

    if (isAutoScrollRef.current) {
      terminalBodyRef.current.scrollTop = terminalBodyRef.current.scrollHeight;
    } else {
      setUnreadCount((prev) => prev + 1);
    }
  }, [logs, isExpanded]);

  const handleScroll = useCallback(() => {
    const el = terminalBodyRef.current;
    if (!el) return;

    // A 30px buffer detects if user scrolled away from the bottom edge
    const isAtBottom = el.scrollHeight - el.scrollTop - el.clientHeight <= 30;

    if (isAtBottom) {
      setIsAutoScroll(true);
      setUnreadCount(0);
    } else {
      setIsAutoScroll(false);
    }
  }, []);

  const scrollToTop = () => {
    if (terminalBodyRef.current) {
      setIsAutoScroll(false);
      terminalBodyRef.current.scrollTo({ top: 0, behavior: 'smooth' });
    }
  };

  const scrollToBottom = () => {
    if (terminalBodyRef.current) {
      setIsAutoScroll(true);
      setUnreadCount(0);
      terminalBodyRef.current.scrollTo({
        top: terminalBodyRef.current.scrollHeight,
        behavior: 'smooth',
      });
    }
  };

  const handleDownloadLogs = () => {
    if (logs.length === 0) return;
    const rawContent = logs
      .map((l) => l.msg.replace(ANSI_STRIP_REGEX, ''))
      .join('\n');

    const blob = new Blob([rawContent], { type: 'text/plain;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url;
    link.download = `${audioStreamer?.name || 'container'}-${audioStreamer?.id.slice(0, 8) || 'logs'}-${Date.now()}.log`;
    document.body.appendChild(link);
    link.click();
    document.body.removeChild(link);
    URL.revokeObjectURL(url);
  };

  const handleCopyLine = async (id: string, text: string) => {
    try {
      const cleanText = text.replace(ANSI_STRIP_REGEX, '');
      await navigator.clipboard.writeText(cleanText);
      setCopiedLineId(id);
      setTimeout(() => {
        setCopiedLineId((curr) => (curr === id ? null : curr));
      }, 2000);
    } catch {
      // Clipboard write fallback if permission denied
    }
  };

  useEffect(() => {
    setLogs([]);
    setUnreadCount(0);
    setIsAutoScroll(true);

    if (!audioStreamer) {
      setConnectionStatus('disconnected');
      return;
    }

    setConnectionStatus('connecting');
    const sseUrl = `/api/orchestrator/audio-streamers/${audioStreamer.id}/logs`;
    const eventSource = new EventSource(sseUrl);
    eventSourceRef.current = eventSource;

    const appendLog = (msg: string) => {
      setLogs((prev) => [
        ...prev.slice(-(MAX_LOG_LINES - 1)),
        { id: `${Date.now()}-${Math.random()}`, msg },
      ]);
    };

    eventSource.onopen = () => {
      // The backend replays the full log on every connection, including automatic reconnects
      setLogs([]);
      setUnreadCount(0);
      setConnectionStatus('connected');
    };

    eventSource.onmessage = (event) => {
      const raw = event.data as string;
      const cleanMsg = raw
        .replace(/^\[STDERR\]\s*/, '')
        .replace(DOCKER_TIMESTAMP_REGEX, '');

      appendLog(cleanMsg);
    };

    eventSource.addEventListener('stream-error', (event) => {
      appendLog(`\x1b[31m[Stream error] ${event.data}\x1b[0m`);
    });

    // The container stopped or doesn't exist. Without close(), EventSource would reconnect forever.
    eventSource.addEventListener('end', () => {
      eventSource.close();
      setConnectionStatus('disconnected');
    });

    // Native connection error: the browser retries by itself unless it gave up (CLOSED)
    eventSource.onerror = () => {
      setConnectionStatus(
        eventSource.readyState === EventSource.CLOSED ? 'disconnected' : 'connecting'
      );
    };

    return () => {
      eventSource.close();
      eventSourceRef.current = null;
    };
  }, [audioStreamer?.id, streamAttempt]);

  // Resume when the container is started again after its stream ended.
  // Must stay below the effect above, which replaces the ref when the streamer changes.
  useEffect(() => {
    if (
      containerStatus === 'RUNNING' &&
      eventSourceRef.current?.readyState === EventSource.CLOSED
    ) {
      setStreamAttempt((prev) => prev + 1);
    }
  }, [containerStatus]);

  if (!audioStreamer) return null;

  return (
    <div className={`terminal-drawer ${isExpanded ? 'expanded' : ''}`}>
      <div className="terminal-header-bar" onClick={() => setIsExpanded(!isExpanded)}>
        <div className="terminal-title-left">
          <Terminal size={15} color="var(--brand-cyan)" />
          <span>Container Console</span>
          <span className="terminal-target-chip active">
            {audioStreamer.name} ({audioStreamer.id.slice(0, 8)}) • [{containerStatus ?? 'STOPPED'}]
          </span>
          <span
            style={{
              fontSize: '10.5px',
              color: connectionStatus === 'connected' ? 'var(--status-active)' : 'var(--text-muted)',
              fontFamily: 'var(--font-mono)',
            }}
          >
            {connectionStatus === 'connected' ? '● SSE Live' : connectionStatus === 'connecting' ? '○ Connecting...' : '○ Idle'}
          </span>
        </div>

        <div className="terminal-actions-right" onClick={(e) => e.stopPropagation()}>
          {connectionStatus === 'disconnected' && (
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              style={{ padding: '2px 8px', fontSize: '11px' }}
              onClick={() => setStreamAttempt((prev) => prev + 1)}
              title="Reconnect to the log stream"
            >
              <RefreshCw size={12} />
              <span>Reconnect</span>
            </button>
          )}
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            style={{ padding: '2px 8px', fontSize: '11px' }}
            onClick={handleDownloadLogs}
            disabled={logs.length === 0}
            title="Download logs"
          >
            <Download size={12} />
            <span>Export</span>
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            style={{ padding: '2px 8px', fontSize: '11px' }}
            onClick={() => {
              setLogs([]);
              setUnreadCount(0);
            }}
            title="Clear console"
          >
            <Trash2 size={12} />
            <span>Clear</span>
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            style={{ padding: '2px 6px' }}
            onClick={() => setIsExpanded(!isExpanded)}
            title={isExpanded ? 'Collapse' : 'Expand'}
          >
            {isExpanded ? <ChevronDown size={14} /> : <ChevronUp size={14} />}
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            style={{ padding: '2px 6px' }}
            onClick={onClose}
            title="Close Drawer"
          >
            <X size={14} />
          </button>
        </div>
      </div>

      {isExpanded && (
        <div className="terminal-body-wrapper">
          <div
            className="terminal-body"
            ref={terminalBodyRef}
            onScroll={handleScroll}
          >
            {logs.length === 0 ? (
              <div style={{ color: 'var(--text-muted)' }}>
                {connectionStatus === 'connecting'
                  ? 'Establishing stream...'
                  : 'No logs received yet. Output will appear here as container emits stdout/stderr.'}
              </div>
            ) : (
              logs.map((l) => {
                const isCopied = copiedLineId === l.id;
                return (
                  <div
                    key={l.id}
                    className={`log-line ${isCopied ? 'copied' : ''}`}
                  >
                    <Ansi className="log-msg">{l.msg}</Ansi>
                    <button
                      type="button"
                      className="log-copy-btn"
                      onClick={() => handleCopyLine(l.id, l.msg)}
                      title={isCopied ? 'Copied!' : 'Copy line'}
                    >
                      {isCopied ? (
                        <Check size={11} className="copy-icon-success" />
                      ) : (
                        <Copy size={11} />
                      )}
                    </button>
                  </div>
                );
              })
            )}
          </div>

          <div className="terminal-nav-controls">
            <button
              type="button"
              className="terminal-nav-btn"
              onClick={scrollToTop}
              title="Jump to Top"
            >
              <ArrowUpToLine size={13} />
            </button>
            <button
              type="button"
              className={`terminal-nav-btn ${!isAutoScroll ? 'has-unread' : ''}`}
              onClick={scrollToBottom}
              title="Jump to Bottom"
            >
              <ArrowDownToLine size={13} />
              {!isAutoScroll && unreadCount > 0 && (
                <span className="terminal-unread-pill">
                  {unreadCount > 99 ? '99+' : unreadCount}
                </span>
              )}
            </button>
          </div>
        </div>
      )}
    </div>
  );
};
