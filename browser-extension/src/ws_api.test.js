import { state } from './state.js';
import { sendWsPcmChunk } from './ws_api.js';

test('silent and voiced windows - sent to the bridge - preserve metadata with exactly one payload', () => {
  const sent = [];
  global.WebSocket = { OPEN: 1 };
  state.currentMeetingId = 'example';
  state.wsConnection = {
    readyState: 1,
    send:
      frame => sent.push(JSON.parse(frame)),
  };
  try {
    for (const audio of [57600, 'AQI=']) {
      sendWsPcmChunk('p', 'Test', false, 2, 1, 3601, audio);
    }
    const metadata = { type: 'pcm_chunk', pid: 'p', speaker_name: 'Test', is_local: false,
      seq: 2, chunk_start_ms: 1, chunk_end_ms: 3601, sample_rate: 16000, meeting_id: 'example' };
    expect(sent).toEqual([{ ...metadata, pcm_silence_samples: 57600 }, { ...metadata, pcm_base64: 'AQI=' }]);
  } finally {
    state.wsConnection = null;
    state.currentMeetingId = null;
    delete global.WebSocket;
  }
});
