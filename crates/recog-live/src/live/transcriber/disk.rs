//! Full-volume failures after initialization are recoverable. Keep only the
//! start of each gap, never a queue of audio or meeting text.
use std::io;

use recog_core::meeting_storage::StorageError;

use super::{IncrementalWavWriter, Live, MeetingStorage, NewSegment, Path, Wav, lock, marker};

const LOST: &str = "[Диск заполнен, часть записи может быть потеряна]";
const RECOVERED: &str = "[Запись на диск восстановлена]";

fn disk_marker(text: &str, reason: &str, when: f64) -> NewSegment {
    NewSegment { captured_at: Some(when), audio_offset_ms: -1, ..marker(text, reason) }
}

impl Live {
    fn disk_full(&self, path: Option<&Path>) {
        let Some(key) = path.map(Path::to_owned).or_else(|| self.current_meeting_key()) else { return };
        let now = self.env.clock.wall();
        lock(&self.disk_gaps).entry(key).or_insert_with(|| {
            self.disk_notice(LOST, now);
            now
        });
    }

    fn disk_notice(&self, text: &str, when: f64) {
        self.env.log.line(text);
        self.push_line(format!("\n*{text}* *[{}]*\n", self.hms(when)));
    }

    pub(crate) fn retry_disk_gaps(&self) {
        let mut gaps = lock(&self.disk_gaps);
        if gaps.is_empty() {
            return;
        }
        let Some(storage) = self.storage() else { return };
        gaps.retain(|path, start| {
            if !path.exists() {
                return false;
            }
            // Don't announce recovery on a few free bytes. Require room for
            // another chunk and an actual successful transcript + meta write.
            if crate::golden::available(path).is_ok_and(|space| space < 1 << 20) {
                return true;
            }
            let now = self.env.clock.wall();
            let lost = disk_marker(LOST, "disk_full", *start);
            let recovered = disk_marker(RECOVERED, "disk_recovered", now);
            if let Err(e) = storage.append_disk_gap(path, &lost, &recovered) {
                self.env.log.rate_limited("disk_gap", &format!("Cannot save disk gap: {e}"));
                return true;
            }
            if storage.current_meeting_path().as_ref() == Some(path) {
                self.disk_notice(RECOVERED, now);
            }
            false
        });
    }

    pub(super) fn live_write<T: Default>(
        &self,
        result: Result<T, StorageError>,
        path: Option<&Path>,
    ) -> Result<T, String> {
        match result {
            Ok(value) => Ok(value),
            Err(StorageError::Full(_)) => {
                self.disk_full(path);
                Ok(T::default())
            }
            Err(e) => Err(e.to_string()),
        }
    }

    pub(super) fn store_row(&self, storage: &MeetingStorage, row: &NewSegment) -> Result<Option<i64>, String> {
        let path = storage.current_meeting_path();
        self.live_write(storage.append_segment(row).map(Some), path.as_deref())
    }

    pub(super) fn append_capture_row(
        &self,
        storage: &MeetingStorage,
        row: Option<NewSegment>,
        refinable: bool,
    ) -> Result<Option<i64>, String> {
        let Some(mut row) = row else { return Ok(None) };
        row.refinable = refinable;
        self.store_row(storage, &row)
    }

    pub(super) fn full_volume(&self, e: io::Error, path: Option<&Path>) -> Result<(), String> {
        if e.kind() != io::ErrorKind::StorageFull {
            return Err(e.to_string());
        }
        self.disk_full(path);
        Ok(())
    }

    pub(super) fn finish_track(&self, writer: &mut IncrementalWavWriter) -> Result<(), String> {
        writer.finalize().or_else(|e| self.full_volume(e, writer.path.parent()))
    }

    pub(super) fn track_offset(
        &self,
        wav: &mut Wav,
        mic: bool,
        result: io::Result<Option<i64>>,
    ) -> Result<Option<i64>, String> {
        let error = match result {
            Ok(offset) => return Ok(offset),
            Err(e) => e,
        };
        let track = if mic { &wav.mic } else { &wav.system };
        self.full_volume(error, track.as_ref().and_then(|writer| writer.path.parent()))?;
        if !mic {
            wav.system_anchor = None;
            wav.system_valid_from_ms = Some(f64::INFINITY);
        }
        Ok(Some(-1))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{NextChunk, PcmTimeline, write_system_wav};
    use super::*;
    use crate::clock::ManualClock;
    use crate::live::replay::{ReplayAsr, ReplayCapture};
    use crate::live::{LiveEnv, LiveOptions, SpeechDetector, speech::SpeechMap};
    use crate::log::Logger;
    use recog_core::meeting_storage::StorageOptions;
    use recog_core::pyjson::Value;
    use std::sync::Arc;

    struct Loud;
    impl SpeechDetector for Loud {
        fn speech(&self, _: &[f32]) -> SpeechMap {
            SpeechMap::new(512, vec![true; 10])
        }
    }

    fn recording(dir: &Path, clock: &ManualClock) -> Arc<Live> {
        let env = LiveEnv {
            data_dir: dir.to_owned(),
            dedup_max_gap_s: 2.,
            legacy_mic_name: "Me".into(),
            clock: clock.shared(),
            zone: Arc::new(recog_core::time::SystemClock),
            log: Logger::capture(clock.shared()).0,
            out: Arc::new(|_| {}),
        };
        let live = Live::new(
            LiveOptions { save_audio: true, ..Default::default() },
            env,
            Arc::new(ReplayAsr::default()),
            Arc::new(Loud),
            Some(Arc::new(ReplayCapture::default())),
            Some(Arc::new(ReplayCapture::default())),
        )
        .unwrap();
        live.start_storage_session(Arc::new(
            MeetingStorage::new(&dir.join("meetings"), StorageOptions::new(dir)).unwrap(),
        ))
        .unwrap();
        live
    }

    #[test]
    fn given_full_audio_and_transcript_writes_when_space_returns_then_one_timed_pair_and_fresh_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(100.);
        let live = recording(dir.path(), &clock);
        live.set_system_wav_anchor(Some((90000., 4000)));
        let full = || Err(io::Error::from_raw_os_error(28));
        {
            let mut wav = lock(&live.wav);
            assert_eq!(live.track_offset(&mut wav, true, full()).unwrap(), Some(-1));
            assert!(wav.system_anchor.is_some());
            assert_eq!(live.track_offset(&mut wav, false, full()).unwrap(), Some(-1));
            assert!(wav.system_anchor.is_none());
            assert_eq!(PcmTimeline::new(&wav, 100.).audio_offset_ms(99000.), -1);
            let next = NextChunk::new(vec![0.; 48000], 105., 0, false);
            write_system_wav(&mut wav, &next).unwrap();
            let after = PcmTimeline::new(&wav, 108.);
            assert_eq!(after.audio_offset_ms(101000.), -1);
            assert_eq!(after.audio_offset_ms(106000.), 1000);
        }
        let failed = Err(StorageError::Full("full".into()));
        assert_eq!(live.live_write::<Option<i64>>(failed, None).unwrap(), None);
        assert_eq!(live.transcript_lines().len(), 1);
        clock.advance(8.);
        live.retry_disk_gaps();
        live.retry_disk_gaps();
        live.handle_mic_chunk("test", "00:01:48", 108., live.generation()).unwrap();
        let rows = live.storage().unwrap().get_current_transcript().unwrap();
        assert_eq!(rows.len(), 3);
        for (i, reason) in ["disk_full", "disk_recovered"].iter().enumerate() {
            let row = rows[i].as_object().unwrap();
            assert_eq!(row.get("uncertain_reason"), Some(&Value::from(*reason)));
            let ts = row.get("ts").unwrap().as_str().unwrap();
            assert_eq!(recog_core::time::fromisoformat(ts).unwrap().utc_micros(), Some([100, 108][i] * 1_000_000));
        }
        assert_eq!(live.transcript_lines().len(), 3);
        assert!(live.live_write::<()>(Err(StorageError::Os("other".into())), None).is_err());
        assert!(live.full_volume(io::Error::other("other"), None).is_err());
    }
}
