import { state, constants } from './state.js';
import { updateWsIndicatorPlatform, handleTranscript, handleTranscriptHistory, handleTranscriptRefine, handleNewMeeting, handleCopilotReply, handleCopilotStatus, appendCopilotSystemMessage, handleCopilotBridgeDisconnect, suspendCopilotChat } from './ui.js';
import { handleMeetingJoinRejected } from './meeting.js';
import { getActiveSpeaker, sendParticipantsUpdate, sendFilteredSpeakerUpdate } from './speaker.js';
import { sendWsMessage } from './ws_api.js';
import { isInMeeting, sendMeetingJoin, startMeetingCheck } from './meeting.js';
import { getPlatformAdapter } from './platforms/index.js';
import { handleSnapshotRequest, resetSnapshots } from './screen_snapshot.js';

/**
 * `meeting_ended` is broadcast to every extension client, and the bridge now
 * ends a meeting as soon as its owner tab drops — so a tab merely loaded on a
 * conference host (the content script connects to the bridge with or without a
 * call) receives it too. Only the tab actually in that meeting should narrate
 * it, so this match is strict: an idle tab has `currentMeetingId === null` and
 * stays quiet. The transcript guards in `ui.js` deliberately do the opposite
 * and pass unknown ids through — dropping a transcript row costs data,
 * dropping a system line costs nothing.
 */
function isOurMeeting(data) {
  return Boolean(state.currentMeetingId) && data.meeting_id === state.currentMeetingId;
}

// meeting_started goes to every tab before the joining tab's transcript_history.
// Wait for that confirmation so the announcement goes into the right chat.
let pendingMeetingStart = null;

/**
 * `transcript_history` answers this tab's accepted `meeting_join` (or its own
 * transcript request). The join made the bridge clear participant state, and
 * a participants frame sent before it by the periodic refresh is gone: report
 * the participants again, own microphone included, which an adapter that
 * reports only on change (Zoom) would not resend. A tab whose join was refused
 * has no `currentMeetingUrl` and stays quiet.
 */
function resendParticipantsAfterJoin() {
  if (!state.currentMeetingUrl || !isInMeeting()) return;
  const adapter = getPlatformAdapter();
  const conf = adapter ? adapter.getConference() : window.$conf;
  if (conf) sendParticipantsUpdate(conf);
}

// Bridge frame type → its handler. A Map, so a type such as `constructor`
// finds nothing.
const FRAME_HANDLERS = new Map([
  ['transcript', handleTranscript],
  [
    'transcript_history',
    (data) => {
      handleTranscriptHistory(data);
      const started = pendingMeetingStart;
      pendingMeetingStart = null;
      if (data.meeting_id && started?.meeting_id === data.meeting_id) {
        const title = started.meeting_title ? ` — ${started.meeting_title}` : '';
        appendCopilotSystemMessage(`Встреча началась${title}`);
      }
      resendParticipantsAfterJoin();
    },
  ],
  ['transcript_refine', handleTranscriptRefine],
  ['new_meeting', handleNewMeeting],
  // Platform dispatch is centralized in the handler: ensureCopilotContent
  // → createCopilotContent() mounts the copilot chat into the floating
  // panel on floating-panel platforms (matrix / vas3k) and the KTalk tab
  // otherwise, so copilot frames reach the right surface on every platform.
  ['copilot_reply', handleCopilotReply],
  ['copilot_status', handleCopilotStatus],
  [
    'meeting_started',
    (data) => {
      pendingMeetingStart = { meeting_id: data.meeting_id, meeting_title: data.meeting_title };
    },
  ],
  [
    'meeting_ended',
    (data) => {
      pendingMeetingStart = null;
      if (isOurMeeting(data)) {
        appendCopilotSystemMessage('Встреча закончилась');
      }
    },
  ],
  [
    'meeting_join_rejected',
    (data) => {
      pendingMeetingStart = null;
      const notice = handleMeetingJoinRejected(data);
      suspendCopilotChat();
      if (notice) appendCopilotSystemMessage(notice);
    },
  ],
  [
    'screen_share_snapshot_request',
    (data) => {
      handleSnapshotRequest(data);
    },
  ],
]);

export function connectWebSocket() {
  if (state.wsConnection && state.wsConnection.readyState === WebSocket.OPEN) {
    return;
  }

  try {
    state.wsConnection = new WebSocket(constants.WS_URL);

    state.wsConnection.onopen = () => {
      console.log('[KTalk Transcript] WebSocket connected');
      state.wsConnected = true;
      updateWsIndicatorPlatform(true);
      // Reset channel-status indicator on bridge reconnect: the prior
      // session's `channel_disconnected` (set by `onclose` /
      // `handleCopilotBridgeDisconnect`) is no longer authoritative — the
      // bridge will replay the actual channel state via a `channel_connected`
      // primer in `_handle_client` if a channel client is registered.
      // Without this reset the indicator would stay stuck on "channel
      // offline" forever even after the channel came back.
      state.copilotChannelStatus = 'unknown';
      // Pasted images go only to a bridge whose own agent_state primer says it
      // relays them: the bridge may have been updated or rolled back meanwhile.
      state.copilotChatImages = false;

      // Send participants for both KTalk and vas3k. The join goes first: the
      // bridge clears participant and speaker state on meeting_join, and an
      // adapter that reports only on change (Zoom) would not resend them.
      const adapter = getPlatformAdapter();
      if (adapter) {
        // Use the same membership predicate as the periodic join/leave check.
        const conf = isInMeeting() ? adapter.getConference() : null;
        if (conf) {
          sendMeetingJoin();
          sendParticipantsUpdate(conf);
          const activeSpeaker = getActiveSpeaker(conf);
          sendFilteredSpeakerUpdate(activeSpeaker);
        }
      } else if (isInMeeting()) {
        sendMeetingJoin();
        sendParticipantsUpdate(window.$conf);
        const activeSpeaker = getActiveSpeaker(window.$conf);
        sendFilteredSpeakerUpdate(activeSpeaker);
      }

      startMeetingCheck();

      // Clock sync for accurate timestamp correlation
      sendWsMessage({ type: 'clock_sync', browser_time: Date.now() });

      // Re-sync clock every 30 seconds
      state.clockSyncTimer = setInterval(() => {
        sendWsMessage({ type: 'clock_sync', browser_time: Date.now() });
      }, 30000);
    };

    state.wsConnection.onclose = () => {
      console.log('[KTalk Transcript] WebSocket disconnected');
      pendingMeetingStart = null;
      state.wsConnected = false;
      // A snapshot of this connection sends nothing over the next one.
      resetSnapshots();
      updateWsIndicatorPlatform(false);
      // Surface the bridge drop in the Copilot tab — flip pending
      // placeholders to error and re-enable input. Otherwise an in-flight
      // chat would leave the textarea disabled until the user reloaded.
      try {
        handleCopilotBridgeDisconnect();
      } catch (e) {
        console.log('[KTalk Copilot] bridge-disconnect handler failed:', e);
      }

      if (state.clockSyncTimer) {
        clearInterval(state.clockSyncTimer);
        state.clockSyncTimer = null;
      }

      if (!state.wsReconnectTimer) {
        state.wsReconnectTimer = setTimeout(() => {
          state.wsReconnectTimer = null;
          connectWebSocket();
        }, 5000);
      }
    };

    state.wsConnection.onerror = () => {
      state.wsConnected = false;
    };

    const socket = state.wsConnection;
    socket.onmessage = (event) => {
      try {
        const data = JSON.parse(event.data);
        // A reconnect can reach an older bridge. Negotiate on this socket only.
        if (data.type === 'transcript_history') {
          socket.pcmSilence = data.pcm_silence_samples === true;
        }
        FRAME_HANDLERS.get(data.type)?.(data);
      } catch (e) {
        console.log('[KTalk Transcript] Parse error:', e);
      }
    };

  } catch (e) {
    console.log('[KTalk Transcript] Connection failed:', e);
  }
}
