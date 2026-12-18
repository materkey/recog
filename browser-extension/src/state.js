export const constants = {
  MAX_HISTORY: 100,
  SPEAKING_THRESHOLD_MS: 500,
  // Memory guard only: a meeting yields ~14 lines/min, so this is ~6 hours.
  // A cap a real meeting can reach makes the transcript look cut at the start.
  MAX_TRANSCRIPT_LINES: 5000,
  WS_URL: 'ws://localhost:8766',
  FLATNESS_THRESHOLD: 0.15,
  AUDIO_FILTER_ENABLED: true,
  PCM_REBIND_ENABLED: true,
  PCM_WEBRTC_DIAGNOSTICS_ENABLED: true,
  PCM_STATS_INTERVAL_MS: 1000,
  PCM_STATS_SEND_INTERVAL_MS: 2000,
  PCM_REBIND_COOLDOWN_MS: 4000,
  AI_LAST_VIEW_KEY: 'ktalk-ai-last-view'
};

export const state = {
  transcriptContentElement: null,

  speakerHistory: [],
  currentSpeaker: null,
  speakingStartTime: null,

  transcriptLines: [],

  wsConnection: null,
  wsReconnectTimer: null,
  wsConnected: false,

  conferenceReady: false,
  conferenceReadyTimeout: null,

  currentMeetingUrl: null,
  currentMeetingId: null,
  // The meeting the transcript lines came from; a join rejection clears
  // currentMeetingId but not this.
  transcriptMeetingId: null,
  meetingCheckInterval: null,

  debugPanelElement: null,
  debugVisible: false,
  lastParticipants: [],
  lastActiveSpeaker: null,
  lastParticipantsMapSize: 0,
  lastJitsiParticipantsCount: 0,
  lastJitsiParticipantsMapCount: 0,
  autoScrollEnabled: true,
  privacyMode: localStorage.getItem('ktalk-privacy-mode') === 'true',
  participantsRefreshTimer: null,
  clockSyncTimer: null,
  activeConfRef: null,
  activeJitsiConf: null,
  audioFilterSuppressCount: 0,
  audioFilterLastFlatness: null,
  audioFilterLastReason: null,

  bioRead: {
    enabled: false,
    fixation: 40,
    tailOpacity: 60,
    minWordLength: 3,
    maxHeadRatio: 0.6,
    ignoreNumbers: true,
    panelOpen: false
  },

  // Leaving changes currentMeetingId to a background recording. Keep the
  // previous chat off screen until this tab's next join is confirmed.
  copilotMeetingId: null,
  previousCopilotChat: null,
  copilotMessages: [],
  copilotPending: new Map(),
  copilotProactiveMutedUntil: 0,
  copilotChannelStatus: 'unknown',
  copilotAgentState: 'offline',
  copilotLastProactiveAt: 0,
  copilotContentElement: null,
  // Images pasted for the next question (copilot_attachments.js).
  copilotAttachments: [],
  // The bridge of this connection relays pasted images (its agent_state primer).
  copilotChatImages: false,
  isCopilotActive: false,
  copilotUnread: false,
  lastAiView: localStorage.getItem(constants.AI_LAST_VIEW_KEY) || 'transcript',

  // Active view of the floating panel (Jitsi / matrix platforms): the panel
  // hosts both the transcript and the ported Copilot chat view.
  vas3kActiveView: 'transcript'
};
