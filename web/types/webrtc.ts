export type EncodingType = 'h264' | 'hevc' | 'av1';

export interface StreamConfig {
  width: number;
  height: number;
  fps: number;
  encoding: EncodingType;
  bitrateKbps?: number;
  hdr?: boolean;
  audioChannels?: number;
  audioCodec?: 'opus' | 'aac';
  muteHostAudio?: boolean;
  profile?: string;
  appId?: number;
  resume?: boolean;
  clientName?: string;
  clientUuid?: string;
  videoPacingMode?: 'latency' | 'balanced' | 'smoothness';
  videoPacingSlackMs?: number;
  videoMaxFrameAgeMs?: number;
  videoMaxFrameAgeFrames?: number;
}

export interface WebRtcStatsSnapshot {
  videoBitrateKbps?: number;
  videoFps?: number;
  audioBitrateKbps?: number;
  packetsLost?: number;
  roundTripTimeMs?: number;
  videoBytesReceived?: number;
  audioBytesReceived?: number;
  videoPacketsReceived?: number;
  audioPacketsReceived?: number;
  videoFramesReceived?: number;
  videoFramesDecoded?: number;
  videoFramesDropped?: number;
  videoDecodeMs?: number;
  videoJitterMs?: number;
  audioJitterMs?: number;
  videoJitterBufferMs?: number;
  audioJitterBufferMs?: number;
  videoPlayoutDelayMs?: number;
  audioPlayoutDelayMs?: number;
  videoCodec?: string;
  audioCodec?: string;
  candidatePair?: {
    state?: string;
    protocol?: string;
    localAddress?: string;
    localPort?: number;
    localType?: string;
    remoteAddress?: string;
    remotePort?: number;
    remoteType?: string;
  };
}

export interface GamepadFeedbackMessage {
  type: 'gamepad_feedback';
  event: 'rumble' | 'rumble_triggers' | 'motion_event_state';
  id: number;
  lowfreq?: number;
  highfreq?: number;
  left?: number;
  right?: number;
  motionType?: number;
  reportRate?: number;
}

export interface InputModifiers {
  alt: boolean;
  ctrl: boolean;
  shift: boolean;
  meta: boolean;
}

export type InputMessage =
  | {
      type: 'mouse_move';
      x: number;
      y: number;
      buttons: number;
      modifiers: InputModifiers;
      ts: number;
    }
  | {
      type: 'mouse_down' | 'mouse_up';
      button: number;
      x: number;
      y: number;
      modifiers: InputModifiers;
      ts: number;
    }
  | {
      type: 'wheel';
      dx: number;
      dy: number;
      x: number;
      y: number;
      modifiers: InputModifiers;
      ts: number;
    }
  | {
      type: 'key_down' | 'key_up';
      key: string;
      code: string;
      repeat: boolean;
      modifiers: InputModifiers;
      ts: number;
    }
  | {
      type: 'gamepad_connect';
      id: number;
      gamepadType: number;
      capabilities: number;
      supportedButtons: number;
      ts: number;
    }
  | {
      type: 'gamepad_disconnect';
      id: number;
      activeMask: number;
      ts: number;
    }
  | {
      type: 'gamepad_state';
      id: number;
      activeMask: number;
      buttons: number;
      gamepadType?: number;
      capabilities?: number;
      supportedButtons?: number;
      lt: number;
      rt: number;
      lsX: number;
      lsY: number;
      rsX: number;
      rsY: number;
      ts: number;
    }
  | {
      type: 'gamepad_motion';
      id: number;
      motionType: number;
      x: number;
      y: number;
      z: number;
      ts: number;
    };
