import { state } from './state.js';

let messageSeq = 0;


export function sendWsMessage(data) {
  if (state.wsConnection && state.wsConnection.readyState === WebSocket.OPEN) {
    state.wsConnection.send(JSON.stringify(data));
  }
}

export function sendWsSpeakerUpdate(speaker) {
  sendWsMessage({
    type: 'speaker_update',
    speaker: speaker,
    timestamp: Date.now(),
    seq: ++messageSeq
  });
}

export function sendWsParticipants(participants, localMicMuted = null) {
  const message = {
    type: 'participants_update',
    participants: participants
  };
  if (typeof localMicMuted === 'boolean') message.localMicMuted = localMicMuted;
  sendWsMessage(message);
}

export function sendWsConnectionStatus(connected) {
  sendWsMessage({
    type: 'connection_status',
    connected: connected
  });
}

export function sendWsPcmChunk(pid, speakerName, isLocal, seq, startMs, endMs, payload) {
  // Tag every chunk with the tab's current meeting_id so the bridge can
  // drop sibling-tab PCM when two KTalk tabs are open at once. Without
  // this, audio from an older tab keeps flowing into whichever meeting
  // joined the bridge most recently and contaminates its transcript.jsonl.
  const meetingId = state.currentMeetingId || null;
  sendWsMessage({
    type: 'pcm_chunk',
    pid: pid,
    speaker_name: speakerName,
    is_local: !!isLocal,
    seq: seq,
    chunk_start_ms: startMs,
    chunk_end_ms: endMs,
    sample_rate: 16000,
    ...(typeof payload === 'number' ? { pcm_silence_samples: payload } : { pcm_base64: payload }),
    meeting_id: meetingId,
  });
}

export function sendWsPcmTransportStats(stats) {
  sendWsMessage({
    type: 'pcm_transport_stats',
    stats: stats || {},
    timestamp: Date.now(),
  });
}

export function newCopilotRequestId() {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return 'copilot_' + crypto.randomUUID();
  }
  return 'copilot_' + Date.now().toString(36) + '_' + Math.random().toString(36).slice(2, 10);
}

// A question with images is sent under the id its parts already went with, and says
// how many there are.
export function sendCopilotChatMessage({
  text, meetingId, meetingTitle, transcriptWindow, requestId = newCopilotRequestId(), imageCount = 0
}) {
  const message = {
    type: 'copilot_chat_message',
    request_id: requestId,
    text: text,
    meeting_id: meetingId || null,
    meeting_title: meetingTitle || null,
    transcript_window: transcriptWindow || [],
    created_at: Date.now()
  };
  if (imageCount > 0) message.image_count = imageCount;
  sendWsMessage(message);
  return requestId;
}
