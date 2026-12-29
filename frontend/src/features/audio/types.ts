export type FileSystemType = 'File' | 'Folder';

export interface FileSystemEntry {
  fs_type: FileSystemType;
  name: string;
  // Bytes; null for folders
  size: number | null;
  // Seconds; null for folders and for files whose duration couldn't be computed
  duration: number | null;
}

export interface PageMetadata {
  current_page: number;
  page_size: number;
  total_items: number;
  total_pages: number;
}

export interface FileSystemEntriesPage {
  items: FileSystemEntry[];
  metadata: PageMetadata;
}

export type ViewMode = 'list' | 'grid';

export interface AudioPlaybackState {
  playingFileName: string | null;
  isPlaying: boolean;
  currentTime: number;
  duration: number;
  volume: number;
  isMuted: boolean;
  isLoading: boolean;
}

