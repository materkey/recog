/* global CopilotImages -- copilot-images.js, loaded before this file */
/**
 * Recog Transcripts - Vanilla JS SPA
 */

// --- API ---

const api = {
    async getMeetings() {
        const res = await fetch('/api/meetings');
        if (!res.ok) throw new Error('Failed to fetch meetings');
        return res.json();
    },

    async getMeeting(id) {
        const res = await fetch(`/api/meetings/${id}`);
        if (!res.ok) throw new Error('Meeting not found');
        return res.json();
    },

    async getTranscript(id) {
        const res = await fetch(`/api/meetings/${id}/transcript`);
        if (!res.ok) throw new Error('Transcript not found');
        return res.json();
    },

    async getLiveStatus() {
        const res = await fetch('/api/live/status');
        if (!res.ok) throw new Error('Failed to get live status');
        return res.json();
    },

    async searchTranscripts(query) {
        const res = await fetch(`/api/search?q=${encodeURIComponent(query)}`);
        if (!res.ok) throw new Error('Search failed');
        return res.json();
    },

    async generateTitle(id) {
        const res = await fetch(`/api/meetings/${id}/generate-title`, {
            method: 'POST'
        });
        if (!res.ok) {
            const error = await res.json().catch(() => ({}));
            throw new Error(error.detail || 'Failed to generate title');
        }
        const result = await res.json();
        views.meetings.invalidate();
        return result;
    },

    async deleteMeeting(id) {
        const res = await fetch(`/api/meetings/${id}`, { method: 'DELETE' });
        if (!res.ok) {
            const error = await res.json().catch(() => ({}));
            throw new Error(error.detail || 'Failed to delete meeting');
        }
        const result = await res.json();
        views.meetings.invalidate();
        return result;
    },

    async getPrompts() {
        const res = await fetch('/api/prompts');
        if (!res.ok) throw new Error('Failed to load prompts');
        return res.json();
    },

    async getIncrements(meetingId) {
        const res = await fetch(`/api/meetings/${meetingId}/increments`);
        if (!res.ok) throw new Error('Failed to load saved results');
        return res.json();
    },

    async getIncrement(meetingId, promptId, version) {
        const res = await fetch(`/api/meetings/${meetingId}/increments/${encodeURIComponent(promptId)}/${version}`);
        if (!res.ok) return null;
        return res.json();
    }
};


// --- Router ---

const router = {
    routes: {
        '/': 'meetings',
        '/live': 'live',
        '/meeting/:id': 'meeting'
    },

    init() {
        window.addEventListener('hashchange', () => this.handleRoute());
        this.handleRoute();
    },

    navigate(path) {
        window.location.hash = path;
    },

    handleRoute() {
        const hash = window.location.hash.slice(1) || '/';

        // Update nav links
        document.querySelectorAll('.nav-link').forEach(link => {
            link.classList.remove('active');
            if (link.getAttribute('href') === '#' + hash) {
                link.classList.add('active');
            }
        });

        // Match route
        if (hash === '/' || hash === '') {
            this.showView('meetings');
            views.meetings.load();
        } else if (hash === '/live') {
            this.showView('live');
            views.live.connect();
        } else if (hash.startsWith('/meeting/')) {
            const id = hash.replace('/meeting/', '');
            this.showView('meeting');
            views.meeting.load(id);
        }
    },

    showView(name) {
        // Disconnect live if leaving; a detached Copilot panel still needs the stream
        if (name !== 'live' && !copilotState.detachedWindow) {
            views.live.disconnect();
        }

        document.querySelectorAll('.view').forEach(v => v.style.display = 'none');
        const view = document.getElementById('view-' + name);
        // No value of its own: the stylesheet lays the shown view out.
        if (view) view.style.display = '';
    }
};


// --- Views ---

// A saved list row with the fields the cards read, of the types they expect.
function isCachedMeeting(m) {
    return m && typeof m.id === 'string' && typeof m.created_at === 'string' &&
        (m.title == null || typeof m.title === 'string') &&
        (m.participants == null || Array.isArray(m.participants));
}

const meetingListCache = {
    key: 'recog.meetings.v1',
    maxAgeMs: 5 * 60 * 1000,

    read() {
        try {
            const cached = JSON.parse(sessionStorage.getItem(this.key));
            const age = Date.now() - cached?.savedAt;
            if (!Number.isFinite(age) || age < 0 || age > this.maxAgeMs) return null;
            if (!Array.isArray(cached.meetings) || !cached.meetings.every(isCachedMeeting)) return null;
            return cached.meetings;
        } catch {
            return null;
        }
    },

    write(meetings) {
        try {
            sessionStorage.setItem(this.key, JSON.stringify({ savedAt: Date.now(), meetings }));
        } catch { /* Storage can be disabled or full; the in-memory list still works. */ }
    },

    clear() {
        try { sessionStorage.removeItem(this.key); } catch { /* Optional cache. */ }
    }
};

// Display names for the sources recog records itself. An installation names
// the sources of its own importers in [sources.labels] of its config.toml,
// which the server sends as each meeting's source_label; any other source is
// shown as is.
const SOURCE_LABELS = {
    ktalk: 'KTalk',
    vas3k: 'vas3k',
    jitsi: 'Jitsi',
    matrix: 'Matrix',
    gmeet: 'Google Meet',
    zoom: 'Zoom',
    orphan: 'Orphan',
    local: 'Local',
    diarized: 'Diarized',
};

// Choices of the source dropdown that select across sources, not one of them.
const CROSS_SOURCE_FILTERS = new Map([
    ['except-orphan', {
        label: 'All except Orphan',
        matches: (m) => m.source !== 'orphan',
    }],
    ['active', {
        label: 'Active (LIVE)',
        matches: (m) => m.is_active,
    }],
]);

function sourceLabels(meetings) {
    const labels = { ...SOURCE_LABELS };
    for (const m of meetings) {
        if (m.source_label) labels[m.source] = m.source_label;
    }
    return labels;
}

// A transcript_refine update the live view can apply: a positive numeric
// segment id and a text.
function isRefineUpdate(update) {
    if (update == null || typeof update !== 'object') return false;
    if (typeof update.segment_id !== 'number' || update.segment_id <= 0) return false;
    return typeof update.text === 'string';
}

function showRefinedRow(row, text) {
    const textEl = row.querySelector('.segment-text');
    if (textEl) {
        textEl.textContent = text;
    }
    row.dataset.refined = 'true';
    row.title = '';
}

const views = {
    meetings: {
        meetings: [],
        filterSource: localStorage.getItem('filterSource') ?? 'ktalk',
        filterTitle: localStorage.getItem('filterTitle') ?? '',
        searchMode: localStorage.getItem('searchMode') ?? 'title',
        searchTimeout: null,
        _listenersInitialized: false,
        _hasLoaded: false,
        _loadId: 0,

        invalidate() {
            // A GET started before a mutation must not repopulate either cache.
            this._loadId++;
            this._hasLoaded = false;
            this.meetings = [];
            meetingListCache.clear();
            if ((window.location.hash.slice(1) || '/') === '/') this.load();
        },

        async load() {
            const loadId = ++this._loadId;
            const container = document.getElementById('meetings-list');
            const status = document.getElementById('meetings-status');
            const saved = this._hasLoaded ? this.meetings : meetingListCache.read();
            container.setAttribute('aria-busy', 'true');
            status.textContent = saved !== null ? 'Updating saved meetings…' : '';

            // Restore filter values to UI
            const sourceSelect = document.getElementById('filter-source');
            const titleInput = document.getElementById('filter-title');
            const searchModeSelect = document.getElementById('search-mode');
            this.renderSourceOptions();
            titleInput.value = this.filterTitle;
            searchModeSelect.value = this.searchMode;

            // Init date picker
            DatePicker.init('filter-date', () => this.render());

            if (saved !== null) {
                this.meetings = saved;
                this.renderSourceOptions();
                this.render();
            } else {
                container.innerHTML = '<div class="loading">Loading meetings...</div>';
            }

            // Setup filter listeners only once (prevents duplicates on view re-entry)
            this.bindFilterListeners(sourceSelect, searchModeSelect, titleInput);

            try {
                const meetings = await api.getMeetings();
                if (loadId !== this._loadId) return;
                this.meetings = meetings;
                this._hasLoaded = true;
                this.renderSourceOptions();
                this.render();
                status.textContent = '';
                meetingListCache.write(meetings);
            } catch (e) {
                if (loadId !== this._loadId) return;
                this.showLoadFailure(e, saved !== null, container, status);
            } finally {
                if (loadId === this._loadId) container.removeAttribute('aria-busy');
            }
        },

        bindFilterListeners(sourceSelect, searchModeSelect, titleInput) {
            if (!this._listenersInitialized) {
                this._listenersInitialized = true;

                // Setup source filter
                sourceSelect.addEventListener('change', (e) => {
                    this.filterSource = e.target.value;
                    localStorage.setItem('filterSource', this.filterSource);
                    this.render();
                });

                // Setup search mode
                searchModeSelect.addEventListener('change', (e) => {
                    this.searchMode = e.target.value;
                    localStorage.setItem('searchMode', this.searchMode);
                    this.handleSearch();
                });

                // Setup title/content filter with debounce
                titleInput.addEventListener('input', (e) => {
                    this.filterTitle = e.target.value;
                    localStorage.setItem('filterTitle', this.filterTitle);

                    clearTimeout(this.searchTimeout);
                    this.searchTimeout = setTimeout(() => this.handleSearch(), 300);
                });
            }
        },

        showLoadFailure(error, hasSaved, container, status) {
            if (hasSaved) {
                status.textContent = 'Could not refresh meetings. Showing saved list.';
            } else {
                container.innerHTML = `<div class="error">Error: ${escapeHtml(error.message)}</div>`;
            }
        },

        handleSearch() {
            if (this.searchMode === 'content' && this.filterTitle.length >= 2) {
                this.searchContent();
            } else {
                document.getElementById('search-results').style.display = 'none';
                document.getElementById('meetings-list').style.display = '';
                this.render();
            }
        },

        async searchContent() {
            const container = document.getElementById('meetings-list');
            const resultsContainer = document.getElementById('search-results');

            container.style.display = 'none';
            resultsContainer.style.display = '';
            resultsContainer.innerHTML = '<div class="loading">Searching...</div>';

            try {
                const results = await api.searchTranscripts(this.filterTitle);
                this.renderSearchResults(results);
            } catch (e) {
                resultsContainer.innerHTML = `<div class="error">Error: ${escapeHtml(e.message)}</div>`;
            }
        },

        renderSearchResults(results) {
            const container = document.getElementById('search-results');

            if (results.length === 0) {
                container.innerHTML = '<div class="empty">No matches found</div>';
                return;
            }

            container.innerHTML = results.map(r => `
                <div class="search-result">
                    <a href="#/meeting/${r.meeting_id}" class="search-result-header">
                        <span class="search-result-title">${escapeHtml(r.title)}</span>
                        <span class="search-result-date">${formatDate(r.created_at)}</span>
                    </a>
                    <div class="search-result-matches">
                        ${r.matches.map(m => `
                            <div class="search-match">
                                <span class="match-time">${m.ts_display}</span>
                                <span class="match-speaker">${escapeHtml(m.speaker)}:</span>
                                <span class="match-text">${highlightSearch(m.text, this.filterTitle)}</span>
                            </div>
                        `).join('')}
                    </div>
                </div>
            `).join('');
        },

        // Source options come from the meetings actually stored, most frequent
        // first. The saved selection stays listed even when no meeting has it,
        // so the select never silently shows a different filter than applied.
        renderSourceOptions() {
            const counts = new Map();
            for (const m of this.meetings) {
                const source = m.source || 'unknown';
                counts.set(source, (counts.get(source) || 0) + 1);
            }
            const labels = sourceLabels(this.meetings);
            if (this.filterSource && !CROSS_SOURCE_FILTERS.has(this.filterSource) && !counts.has(this.filterSource)) {
                counts.set(this.filterSource, 0);
            }
            const sources = [...counts.keys()].sort((a, b) =>
                counts.get(b) - counts.get(a) || a.localeCompare(b));
            const select = document.getElementById('filter-source');
            select.innerHTML = [
                '<option value="">All sources</option>',
                ...[...CROSS_SOURCE_FILTERS].map(([value, filter]) =>
                    `<option value="${value}">${filter.label}</option>`),
                ...sources.map(source =>
                    `<option value="${escapeHtml(source)}">${escapeHtml(labels[source] || source)}</option>`),
            ].join('');
            select.value = this.filterSource;
        },

        render() {
            const container = document.getElementById('meetings-list');
            let filtered = this.meetings;

            if (this.filterTitle) {
                // Search spans the whole base: date/source narrow browsing, not search
                // (matches the by-content mode, which never applied them)
                const term = this.filterTitle.toLowerCase();
                filtered = filtered.filter(m =>
                    (m.title || '').toLowerCase().includes(term)
                );
            } else {
                // Filter by date
                filtered = DatePicker.filterMeetings(filtered, DatePicker.getDate());

                // Filter by source
                if (this.filterSource) {
                    const crossSource = CROSS_SOURCE_FILTERS.get(this.filterSource);
                    if (crossSource) {
                        filtered = filtered.filter(crossSource.matches);
                    } else {
                        filtered = filtered.filter(m => (m.source || 'unknown') === this.filterSource);
                    }
                }
            }

            if (filtered.length === 0) {
                container.innerHTML = '<div class="empty">No meetings found</div>';
                return;
            }

            container.innerHTML = filtered.map(m => this.renderMeetingCard(m)).join('');
        },

        renderMeetingCard(meeting) {
            const date = new Date(meeting.created_at);
            const dateStr = date.toLocaleDateString('ru-RU', {
                day: 'numeric',
                month: 'short',
                year: 'numeric'
            });
            const timeStr = date.toLocaleTimeString('ru-RU', {
                hour: '2-digit',
                minute: '2-digit'
            });

            const duration = meeting.duration_seconds
                ? formatDuration(meeting.duration_seconds)
                : '-';

            const participants = (meeting.participants || []).slice(0, 3).join(', ');
            const moreParticipants = (meeting.participants || []).length > 3
                ? ` +${meeting.participants.length - 3}`
                : '';

            const sourceClass = `source-${meeting.source || 'unknown'}`;
            const sourceLabel = meeting.source || 'unknown';
            const isActive = meeting.is_active;
            const cardClass = isActive ? 'meeting-card meeting-card-active' : 'meeting-card';

            return `
                <a href="#/meeting/${meeting.id}" class="${cardClass}">
                    <div class="meeting-card-header">
                        <div class="meeting-card-badges">
                            ${isActive ? '<span class="badge-live">LIVE</span>' : ''}
                            <span class="meeting-source ${sourceClass}">${sourceLabel}</span>
                        </div>
                        <span class="meeting-date">${dateStr} ${timeStr}</span>
                    </div>
                    <h3 class="meeting-card-title">${escapeHtml(meeting.title || 'Untitled')}</h3>
                    <div class="meeting-card-meta">
                        <span class="meta-item">
                            <span class="meta-icon">&#9201;</span>
                            ${duration}
                        </span>
                        <span class="meta-item">
                            <span class="meta-icon">&#128172;</span>
                            ${meeting.segment_count || 0} segments
                        </span>
                    </div>
                    ${participants ? `
                        <div class="meeting-card-participants">
                            ${escapeHtml(participants)}${moreParticipants}
                        </div>
                    ` : ''}
                </a>
            `;
        }
    },

    meeting: {
        id: null,
        meta: null,
        segments: [],
        _searchListenerInitialized: false,
        privacyMode: localStorage.getItem('meetingPrivacyMode') === 'true',

        async load(id) {
            this.id = id;
            const titleEl = document.getElementById('meeting-title');
            const metaEl = document.getElementById('meeting-meta');
            const transcriptEl = document.getElementById('transcript');

            titleEl.textContent = 'Loading...';
            metaEl.innerHTML = '';
            transcriptEl.innerHTML = '<div class="loading">Loading transcript...</div>';

            try {
                const [meta, segments] = await Promise.all([
                    api.getMeeting(id),
                    api.getTranscript(id)
                ]);

                this.meta = meta;
                this.segments = segments;

                titleEl.textContent = meta.title || 'Untitled Meeting';
                this.renderMeta(meta, metaEl);
                this.renderTranscript(segments, transcriptEl);

                // Hide Delete while the meeting is still recording (ended_at === null)
                const delBtn = document.getElementById('delete-meeting-btn');
                if (delBtn) delBtn.style.display = meta.ended_at ? '' : 'none';

                // Sync privacy toggle button with persisted state
                syncPrivacyButtons();

                // Setup search (only once)
                if (!this._searchListenerInitialized) {
                    this._searchListenerInitialized = true;
                    document.getElementById('transcript-search').addEventListener('input', (e) => {
                        this.filterTranscript(e.target.value);
                    });
                }
            } catch (e) {
                transcriptEl.innerHTML = `<div class="error">Error: ${escapeHtml(e.message)}</div>`;
            }
        },

        renderMeta(meta, container) {
            const date = new Date(meta.created_at);
            const dateStr = date.toLocaleDateString('ru-RU', {
                weekday: 'long',
                day: 'numeric',
                month: 'long',
                year: 'numeric'
            });
            const timeStr = date.toLocaleTimeString('ru-RU', {
                hour: '2-digit',
                minute: '2-digit'
            });

            const duration = meta.stats?.duration_seconds
                ? formatDuration(meta.stats.duration_seconds)
                : '-';

            const participants = meta.participants
                ? Object.values(meta.participants).map(p => p.name).join(', ')
                : '-';

            // Show generate title button for orphan meetings without title
            const showGenerateTitle = !meta.title && meta.source === 'orphan';

            // Audio tracks
            const hasMicAudio = meta.audio_mic_path && !meta.audio_deleted_at;
            const hasSystemAudio = meta.audio_system_path && !meta.audio_deleted_at;

            container.innerHTML = `
                <div class="meta-grid">
                    <div class="meta-block">
                        <span class="meta-label">Date</span>
                        <span class="meta-value">${dateStr}</span>
                    </div>
                    <div class="meta-block">
                        <span class="meta-label">Time</span>
                        <span class="meta-value">${timeStr}</span>
                    </div>
                    <div class="meta-block">
                        <span class="meta-label">Duration</span>
                        <span class="meta-value">${duration}</span>
                    </div>
                    <div class="meta-block">
                        <span class="meta-label">Source</span>
                        <span class="meta-value">${meta.source || 'unknown'}</span>
                    </div>
                    <div class="meta-block">
                        <span class="meta-label">Segments</span>
                        <span class="meta-value">${meta.stats?.segment_count || 0}</span>
                    </div>
                    <div class="meta-block">
                        <span class="meta-label">Words</span>
                        <span class="meta-value">${meta.stats?.words_count || 0}</span>
                    </div>
                </div>
                ${participants !== '-' ? `
                    <div class="meta-participants">
                        <span class="meta-label">Participants:</span>
                        <span class="meta-value">${escapeHtml(participants)}</span>
                    </div>
                ` : ''}
                ${meta.callrec?.recorder === 'samsung' ? `
                    <div class="meta-participants">
                        <span class="meta-value">Записано: Samsung</span>
                    </div>
                ` : ''}
                ${showGenerateTitle ? `
                    <div class="meta-title-actions">
                        <button class="btn btn-generate-title ai-entry" onclick="generateTitle()">
                            Generate Title (Codex)
                        </button>
                    </div>
                ` : ''}
                ${(hasMicAudio || hasSystemAudio) ? `
                    <div class="meta-audio-tracks">
                        <span class="meta-label">Audio Tracks:</span>
                        <div class="audio-track-list">
                            ${hasMicAudio ? `
                                <div class="audio-track">
                                    <span class="track-icon">🎤</span>
                                    <span class="track-name">Mic</span>
                                </div>
                            ` : ''}
                            ${hasSystemAudio ? `
                                <div class="audio-track">
                                    <span class="track-icon">🔊</span>
                                    <span class="track-name">System</span>
                                </div>
                            ` : ''}
                        </div>
                    </div>
                ` : ''}
            `;
        },

        renderTranscript(segments, container, searchTerm = '') {
            if (segments.length === 0) {
                container.innerHTML = '<div class="empty">No transcript segments</div>';
                return;
            }

            // Group by speaker, preserving segment indices for audio playback
            const grouped = this.groupSegments(segments);

            container.className = 'transcript';

            container.innerHTML = grouped.map(group => {
                // Системные события отображаются как разделители
                if (group.event_type) {
                    return `
                        <div class="transcript-event ${group.event_type}">
                            <span class="event-time">${group.ts_display}</span>
                            <span class="event-text">${escapeHtml(group.text)}</span>
                        </div>
                    `;
                }

                const speakerClass = group.is_local ? 'speaker-local' : 'speaker-other';
                const text = searchTerm
                    ? highlightSearch(group.text, searchTerm)
                    : escapeHtml(group.text);

                // Check if segment has audio data
                const hasAudio = group.segmentIndices && group.segmentIndices.some(idx => {
                    const seg = segments[idx];
                    return seg && seg.audio_offset_ms !== undefined;
                });
                const segmentIndices = group.segmentIndices ? group.segmentIndices.join(',') : '';

                // Play button for segments with audio (only first segment in group)
                const firstSegmentIdx = group.segmentIndices ? group.segmentIndices[0] : null;
                const playButton = hasAudio && firstSegmentIdx !== null ? `
                    <button class="btn-play-segment" onclick="playSegmentAudio('${this.id}', ${firstSegmentIdx}, this)" title="Play audio">
                        <svg class="play-icon" viewBox="0 0 24 24" width="16" height="16">
                            <polygon points="5,3 19,12 5,21" fill="currentColor"/>
                        </svg>
                    </button>
                ` : '';

                return `
                    <div class="transcript-segment ${speakerClass}"
                         data-segment-indices="${segmentIndices}">
                        <div class="segment-content">
                            <div class="segment-header">
                                <span class="segment-speaker">${escapeHtml(group.speaker)}</span>
                                ${playButton}
                                <span class="segment-time">${group.ts_display}</span>
                            </div>
                            <div class="segment-text">${text}</div>
                        </div>
                    </div>
                `;
            }).join('');
        },

        groupSegments(segments) {
            const groups = [];
            let current = null;

            for (let i = 0; i < segments.length; i++) {
                const seg = segments[i];
                // Системные события не группируются
                if (seg.event_type) {
                    if (current) groups.push(current);
                    current = null;
                    groups.push({
                        speaker: seg.speaker,
                        speaker_id: seg.speaker_id,
                        is_local: false,
                        ts_display: seg.ts_display,
                        text: seg.text,
                        event_type: seg.event_type,
                        segmentIndices: [i]
                    });
                    continue;
                }

                if (current && current.speaker_id === seg.speaker_id && seg.cont) {
                    current.text += ' ' + seg.text;
                    current.segmentIndices.push(i);
                } else {
                    if (current) groups.push(current);
                    current = {
                        speaker: seg.speaker,
                        speaker_id: seg.speaker_id,
                        is_local: seg.is_local,
                        ts_display: seg.ts_display,
                        text: seg.text,
                        segmentIndices: [i]
                    };
                }
            }
            if (current) groups.push(current);

            return groups;
        },

        filterTranscript(searchTerm) {
            const container = document.getElementById('transcript');

            if (!searchTerm) {
                this.renderTranscript(this.segments, container);
                return;
            }

            const term = searchTerm.toLowerCase();
            const filtered = this.segments.filter(s =>
                s.text.toLowerCase().includes(term) ||
                s.speaker.toLowerCase().includes(term)
            );

            this.renderTranscript(filtered, container, searchTerm);
        }
    },

    live: {
        ws: null,
        segments: [],
        currentMeeting: null,
        refineEnabled: false,
        followMode: localStorage.getItem('liveFollowMode') !== 'false',
        pendingRefines: new Map(),

        connect() {
            // A detached Copilot panel kept the stream while another view was shown.
            const previous = this.ws;
            this.ws = null;
            if (previous) previous.close();

            this.updateFollowButton();
            syncPrivacyButtons();
            const transcriptEl = document.getElementById('live-transcript');

            this.updateStatus('connecting');
            transcriptEl.innerHTML = '';

            const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
            const ws = new WebSocket(`${protocol}//${window.location.host}/api/live/stream`);
            this.ws = ws;

            ws.onopen = () => {
                if (this.ws !== ws) return;
                this.updateStatus('connected');
            };

            ws.onclose = () => {
                if (this.ws !== ws) return;
                this.ws = null;
                this.updateStatus('disconnected');
                copilotHandleWsClosed();
            };

            ws.onerror = () => {
                if (this.ws !== ws) return;
                this.updateStatus('error');
            };

            ws.onmessage = (event) => {
                if (this.ws !== ws) return;
                const msg = JSON.parse(event.data);
                this.handleMessage(msg);
            };
        },

        disconnect() {
            const ws = this.ws;
            this.ws = null;
            if (ws) ws.close();
            copilotHandleWsClosed();
            this.segments = [];
            this.currentMeeting = null;
            this.pendingRefines.clear();
        },

        updateStatus(status) {
            const statusEl = document.getElementById('live-status');
            const dot = statusEl.querySelector('.status-dot');
            const text = statusEl.querySelector('.status-text');

            dot.className = 'status-dot status-' + status;

            const labels = {
                connecting: 'Connecting...',
                connected: 'Connected',
                disconnected: 'Disconnected',
                error: 'Connection error'
            };
            text.textContent = labels[status] || status;
        },

        // The stream's `init`: the current meeting, its rows, and whether pictures
        // may be pasted into the Copilot chat.
        applyInit(msg, infoEl, transcriptEl) {
            this.currentMeeting = msg.meeting;
            this.segments = msg.segments || [];
            this.refineEnabled = msg.refine_enabled === true;
            CopilotImages.onInit(msg.chat_images);
            // Do NOT clear pendingRefines here: a `transcript_refine`
            // forwarded by the bridge can arrive BEFORE the init
            // handshake completes. Clearing would drop that update,
            // leaving the tier-1 row stuck even though backend
            // emitted a tier-2 refine. `appendSegments` below
            // consumes matching entries per segment id and leaves
            // non-matching entries for future `segments` events.
            // Cross-meeting cleanup: a WS reconnect whose init
            // lands on a different meeting (meeting rotated while
            // we were offline) must not leak the previous
            // meeting's pending refines, since segment_ids restart
            // at 1 per meeting and would alias.
            this.prunePendingRefinesForMeeting(msg.meeting ? msg.meeting.id : null);
            this.renderMeetingInfo(msg.meeting, infoEl);
            this.renderTranscript(transcriptEl);
            updateCopilotControls();
        },

        handleMessage(msg) {
            const infoEl = document.getElementById('live-meeting-info');
            const transcriptEl = document.getElementById('live-transcript');

            switch (msg.type) {
                case 'privacy_updated':
                    applyPrivacyState(msg);
                    break;
                case 'init':
                    this.applyInit(msg, infoEl, transcriptEl);
                    break;

                case 'meeting_change':
                    this.currentMeeting = msg.meeting;
                    this.refineEnabled = msg.refine_enabled === true;
                    this.segments = [];
                    this.pendingRefines.clear();
                    this.renderMeetingInfo(msg.meeting, infoEl);
                    this.renderTranscript(transcriptEl);
                    updateCopilotControls();
                    break;

                case 'segments':
                    this.segments.push(...msg.data);
                    this.appendSegments(msg.data, transcriptEl);
                    break;

                case 'refine_state':
                    // In-place orphan -> KTalk promotion: the meeting becomes
                    // a conference without clearing the rendered transcript.
                    if (!msg.meeting_id || !this.currentMeeting
                            || msg.meeting_id === this.currentMeeting.id) {
                        this.refineEnabled = msg.refine_enabled === true;
                        if (this.currentMeeting && this.refineEnabled) {
                            this.currentMeeting.source = 'ktalk';
                            updateCopilotControls();
                        }
                    }
                    break;

                case 'transcript_refine':
                    this.handleTranscriptRefine(msg, transcriptEl);
                    break;

                case 'copilot_reply':
                case 'copilot_chat_echo':
                    handleCopilotDialogFrame(msg);
                    break;

                case 'copilot_dialog_reset':
                    resetCopilotDialog(msg);
                    break;

                case 'copilot_history':
                    handleCopilotHistory(msg);
                    break;

                case 'copilot_status':
                    handleCopilotStatus(msg);
                    break;

                case 'user_profile_status':
                    window.userProfile?.refresh();
                    break;

                case 'error':
                    infoEl.innerHTML = `<div class="error">${escapeHtml(msg.message)}</div>`;
                    break;
            }
        },

        handleTranscriptRefine(msg, container) {
            const frame = msg || {};
            const refineMeetingId = this.refineMeetingId(frame);
            if (refineMeetingId === undefined) return;
            const updates = Array.isArray(frame.updates) ? frame.updates : [];
            for (const update of updates) {
                if (!isRefineUpdate(update)) continue;
                this.applyRefineUpdate(update.segment_id, update.text, container, {
                    refined_at: frame.refined_at,
                    meeting_id: refineMeetingId,
                });
            }
        },

        // The meeting a refine frame belongs to; undefined when it is for
        // another meeting than the one shown.
        refineMeetingId(frame) {
            const currentId = this.currentMeeting ? this.currentMeeting.id : null;
            if (frame.meeting_id && currentId && frame.meeting_id !== currentId) {
                return undefined;
            }
            return frame.meeting_id || currentId;
        },

        applyRefineUpdate(segmentId, text, container, pendingTag) {
            for (let i = 0; i < this.segments.length; i++) {
                if (this.segments[i].id === segmentId) {
                    this.segments[i].text = text;
                    this.segments[i].refined = true;
                    break;
                }
            }

            const row = container && container.querySelector
                ? container.querySelector(`[data-segment-id="${segmentId}"]`)
                : null;
            if (row) {
                showRefinedRow(row, text);
            } else {
                // Tag with meeting_id so a WS reconnect that lands on
                // a different meeting cannot consume this entry against
                // an unrelated segment sharing the same id (ids restart
                // at 1 per meeting).
                this.pendingRefines.set(segmentId, {
                    text,
                    refined_at: pendingTag.refined_at,
                    meeting_id: pendingTag.meeting_id,
                });
            }
        },

        prunePendingRefinesForMeeting(meetingId) {
            // Drop pending entries whose meeting_id does not match the
            // currently-displayed meeting. Legacy entries without a
            // meeting_id (should not happen, defensive) are kept.
            if (!meetingId) return;
            for (const [segId, entry] of this.pendingRefines) {
                if (entry && entry.meeting_id && entry.meeting_id !== meetingId) {
                    this.pendingRefines.delete(segId);
                }
            }
        },

        renderMeetingInfo(meeting, container) {
            if (!meeting) {
                container.innerHTML = '<div class="empty">No active meeting</div>';
                return;
            }

            const date = new Date(meeting.created_at);
            const dateStr = date.toLocaleDateString('ru-RU');
            const timeStr = date.toLocaleTimeString('ru-RU', {
                hour: '2-digit',
                minute: '2-digit'
            });

            container.innerHTML = `
                <div class="live-meeting-card">
                    <span class="meeting-source source-${meeting.source || 'unknown'}">${meeting.source || 'unknown'}</span>
                    <span class="meeting-title">${escapeHtml(meeting.title || 'Untitled')}</span>
                    <span class="meeting-date">${dateStr} ${timeStr}</span>
                </div>
            `;
        },

        renderTranscript(container) {
            if (this.segments.length === 0) {
                container.innerHTML = '<div class="empty live-waiting">Waiting for transcription...</div>';
                return;
            }

            container.innerHTML = '';
            this.appendSegments(this.segments, container);
        },

        appendSegments(segments, container) {
            // Remove waiting message if present
            const waiting = container.querySelector('.live-waiting');
            if (waiting) waiting.remove();

            for (const seg of segments) {
                this.consumePendingRefine(seg);
                const div = this.renderLiveSegment(seg);
                container.appendChild(div);

                // Remove animation class after animation
                setTimeout(() => div.classList.remove('segment-new'), 500);
            }

            // Auto-scroll to bottom if follow mode is on
            if (this.followMode) {
                container.scrollTop = container.scrollHeight;
            }
        },

        consumePendingRefine(seg) {
            if (seg.id != null && this.pendingRefines.has(seg.id)) {
                const pending = this.pendingRefines.get(seg.id);
                seg.text = pending.text;
                seg.refined = true;
                this.pendingRefines.delete(seg.id);
            }
        },

        renderLiveSegment(seg) {
            const speakerClass = seg.is_local ? 'speaker-local' : 'speaker-other';

            const div = document.createElement('div');
            div.className = `transcript-segment ${speakerClass} segment-new`;
            div.dataset.tsDisplay = seg.ts_display || '';
            if (seg.id != null) {
                div.dataset.segmentId = String(seg.id);
            }
            this.markLiveRefineState(div, seg);

            // Audio playback: the init frame delivers the same full
            // segment list the /audio/{segment_index} endpoint indexes
            // into, and `segments` frames append rows in file order, so
            // the position in this.segments is the API's segment_index.
            const hasAudio = !seg.event_type && seg.audio_offset_ms != null;
            const playButton = hasAudio ? `
                <button class="btn-play-segment" title="Play audio">
                    <svg class="play-icon" viewBox="0 0 24 24" width="16" height="16">
                        <polygon points="5,3 19,12 5,21" fill="currentColor"/>
                    </svg>
                </button>
            ` : '';

            div.innerHTML = `
                <div class="segment-header">
                    <span class="segment-speaker">${escapeHtml(seg.speaker)}</span>
                    ${playButton}
                    <span class="segment-time">${seg.ts_display}</span>
                </div>
                <div class="segment-text">${escapeHtml(seg.text)}</div>
            `;

            this.bindLivePlayButton(div, seg);
            return div;
        },

        // The recorder marks rows with a pending audio window, including microphone turns.
        // Older recordings and mixed conference rows can lack this flag.
        markLiveRefineState(div, seg) {
            if (!seg.event_type && (seg.refinable === true || seg.refined === true)) {
                div.dataset.refined = seg.refined === true ? 'true' : 'false';
                if (div.dataset.refined === 'false') {
                    div.title = 'Предварительная расшифровка — будет уточнена';
                }
            }
        },

        bindLivePlayButton(div, seg) {
            const playBtn = div.querySelector('.btn-play-segment');
            if (playBtn) {
                const segmentIndex = this.segments.indexOf(seg);
                playBtn.addEventListener('click', () => {
                    const meetingId = this.currentMeeting && this.currentMeeting.id;
                    playSegmentAudio(meetingId, segmentIndex, playBtn);
                });
            }
        },

        updateFollowButton() {
            const btn = document.getElementById('follow-btn');
            if (btn) {
                btn.classList.toggle('active', this.followMode);
            }
        },

        toggleFollow() {
            this.followMode = !this.followMode;
            localStorage.setItem('liveFollowMode', this.followMode);
            this.updateFollowButton();

            // Scroll to bottom immediately when enabling
            if (this.followMode) {
                const container = document.getElementById('live-transcript');
                if (container) {
                    container.scrollTop = container.scrollHeight;
                }
            }
        }
    }
};

function toggleFollowMode() {
    views.live.toggleFollow();
}


// --- Copilot Panel ---
// Module-level state so chat history, chip state, and pending requests
// survive view switches (views.live.disconnect() must not clear this).
// The conversation itself is shared: the server replays it to every new
// connection, so F5 and a new tab get it back (local error bubbles stay local).
// The session survives tab close (D2).

const COPILOT_TRANSCRIPT_WINDOW_SIZE = 15;

// Manual Stop is an immediate kill at the supervisor (~2-5 s to ⚫ offline).
// If no offline arrives within this window the stop frame was lost somewhere
// on the webapp → bridge → supervisor path — surface it instead of showing
// "останавливается…" forever (2026-08-06 incident).
const COPILOT_STOP_CONFIRM_TIMEOUT_MS = 15000;

const COPILOT_AGENT_CHIP = {
    online: { icon: '🟢', label: 'online', cls: 'online' },
    working: { icon: '🟡', label: 'working', cls: 'working' },
    spawning: { icon: '🟡', label: 'spawning', cls: 'working' },
    blocked: { icon: '🔴', label: 'blocked', cls: 'blocked' },
    offline: { icon: '⚫', label: 'offline', cls: 'offline' }
};

const COPILOT_CONFERENCE_SOURCES = new Set(['ktalk', 'vas3k', 'jitsi', 'matrix', 'gmeet', 'zoom']);

const copilotState = {
    messages: [],           // {id, kind, text, request_id, status, time}
    pending: new Map(),     // request_id -> {userId, assistantId, createdAt}
    seenDialogIds: new Set(),   // dialog_id of the frames already shown
    agentState: 'offline',
    panelOpen: false,
    unread: false,
    spawnPendingId: null,   // request_id of the in-flight spawn click
    stopPendingId: null,    // request_id of the in-flight stop click
    panelRect: null,        // {left, top, width, height} the user chose; null = default place
    panelGesture: null,     // the drag or resize in progress
    detachedWindow: null    // the floating window holding the panel, if detached
};

// The panel's elements are in the floating window's document while it is
// detached; everything else is looked up on the page.
function copilotEl(id) {
    const detached = copilotState.detachedWindow;
    return (detached && detached.document.getElementById(id)) || document.getElementById(id);
}

function copilotTimeDisplay(ms) {
    return new Date(ms).toLocaleTimeString('ru-RU', {
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit'
    });
}

function copilotNowDisplay() {
    return copilotTimeDisplay(Date.now());
}

function generateCopilotRequestId() {
    return 'copilot_' + crypto.randomUUID();
}

function nextCopilotMsgId() {
    return 'copilot-msg-' + Date.now().toString(36) + '-' + Math.random().toString(36).slice(2, 8);
}

// Single OPEN-guarded send helper: every copilot frame goes through here.
function sendCopilotFrame(frame) {
    const ws = views.live.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) return false;
    ws.send(JSON.stringify(frame));
    return true;
}

function copilotRoleLabel(kind) {
    if (kind === 'user') return 'Вы';
    if (kind === 'assistant') return 'Claude';
    if (kind === 'proactive') return 'Claude · proactive';
    if (kind === 'status') return 'Status';
    if (kind === 'error') return 'Error';
    return kind;
}

function getCopilotMessagesEl() {
    return copilotEl('copilot-messages');
}

function scrollCopilotToBottom() {
    const messagesEl = getCopilotMessagesEl();
    if (messagesEl) messagesEl.scrollTop = messagesEl.scrollHeight;
}

// Text content of a bubble: assistant/proactive kinds render through the
// escape-first renderMarkdown (safe for innerHTML) with .ai-answer
// typography; user/error/status and pending placeholders stay plain text.
function setCopilotMsgText(textEl, msg) {
    const mode = copilotMsgTextMode(msg);
    textEl.className = 'copilot-msg-text' + COPILOT_MSG_TEXT_CLASS[mode];
    if (mode === 'markdown') {
        textEl.innerHTML = renderMarkdown(msg.text || '');
    } else {
        textEl.textContent = msg.text || (mode === 'pending' ? '…' : '');
    }
}

const COPILOT_MSG_TEXT_CLASS = { pending: ' pending', markdown: ' ai-answer', plain: '' };

// 'pending' for an assistant placeholder still waiting, 'markdown' for an
// assistant or proactive answer, 'plain' for everything else.
function copilotMsgTextMode(msg) {
    const isPending = msg.kind === 'assistant'
        && typeof msg.status === 'string'
        && msg.status !== 'done'
        && msg.status !== 'error';
    if (isPending) return 'pending';
    return msg.kind === 'assistant' || msg.kind === 'proactive' ? 'markdown' : 'plain';
}

function renderCopilotMessage(msg) {
    const messagesEl = getCopilotMessagesEl();
    if (!messagesEl) return null;
    const empty = messagesEl.querySelector('.copilot-empty');
    if (empty) empty.remove();

    const wrapper = document.createElement('div');
    wrapper.className = `copilot-msg copilot-msg-${msg.kind}`;
    wrapper.dataset.copilotId = msg.id;
    if (msg.request_id) wrapper.dataset.copilotRequestId = msg.request_id;

    const header = document.createElement('div');
    header.className = 'copilot-msg-header';
    const roleEl = document.createElement('span');
    roleEl.className = 'copilot-msg-role';
    roleEl.textContent = copilotRoleLabel(msg.kind);
    const timeEl = document.createElement('span');
    timeEl.className = 'copilot-msg-time';
    timeEl.textContent = msg.time || copilotNowDisplay();
    header.appendChild(roleEl);
    header.appendChild(timeEl);

    const textEl = document.createElement('div');
    setCopilotMsgText(textEl, msg);

    wrapper.appendChild(header);
    wrapper.appendChild(textEl);
    if (msg.image_count) wrapper.appendChild(CopilotImages.imagesElement(msg));
    messagesEl.appendChild(wrapper);
    scrollCopilotToBottom();
    return wrapper;
}

// Append-only insertion with scroll-to-bottom; returns the message id.
function appendCopilotMessage(msg) {
    if (!msg.id) msg.id = nextCopilotMsgId();
    if (!msg.time) msg.time = copilotNowDisplay();
    copilotState.messages.push(msg);
    renderCopilotMessage(msg);
    noteCopilotUnread(msg.kind);
    return msg.id;
}

// In-place mutation of an existing bubble (no reorder).
function updateCopilotMessage(id, updates) {
    const msg = copilotState.messages.find((m) => m.id === id);
    if (!msg) return;
    Object.assign(msg, updates);

    const messagesEl = getCopilotMessagesEl();
    const el = messagesEl ? messagesEl.querySelector(`[data-copilot-id="${id}"]`) : null;
    if (el) redrawCopilotMessage(el, msg, updates);
}

function redrawCopilotMessage(el, msg, updates) {
    if (updates.kind) {
        el.classList.remove(
            'copilot-msg-user',
            'copilot-msg-assistant',
            'copilot-msg-proactive',
            'copilot-msg-status',
            'copilot-msg-error'
        );
        el.classList.add(`copilot-msg-${msg.kind}`);
        const roleEl = el.querySelector('.copilot-msg-role');
        if (roleEl) roleEl.textContent = copilotRoleLabel(msg.kind);
    }
    if (updates.time != null) {
        const timeEl = el.querySelector('.copilot-msg-time');
        if (timeEl) timeEl.textContent = msg.time;
    }
    const textEl = el.querySelector('.copilot-msg-text');
    if (textEl) setCopilotMsgText(textEl, msg);
}

function noteCopilotUnread(kind) {
    if (kind !== 'assistant' && kind !== 'proactive') return;
    if (copilotState.panelOpen) return;
    copilotState.unread = true;
    updateCopilotUnreadDot();
}

function updateCopilotUnreadDot() {
    const dot = document.getElementById('copilot-unread-dot');
    if (dot) dot.hidden = !copilotState.unread;
}

function updateCopilotChips() {
    const meta = COPILOT_AGENT_CHIP[copilotState.agentState] || COPILOT_AGENT_CHIP.offline;
    for (const id of ['copilot-chip', 'copilot-panel-chip']) {
        const el = copilotEl(id);
        if (!el) continue;
        el.classList.remove('online', 'working', 'blocked', 'offline');
        el.classList.add(meta.cls);
        el.textContent = `${meta.icon} ${meta.label}`;
        el.title = `Copilot session: ${meta.label}`;
    }
}

function updateCopilotControls() {
    const input = copilotEl('copilot-input');
    const sendBtn = copilotEl('copilot-send-btn');
    const stopBtn = copilotEl('copilot-stop-btn');
    const spawning = copilotState.spawnPendingId !== null
        || copilotState.agentState === 'spawning';
    if (input) {
        input.disabled = spawning;
        input.placeholder = spawning ? 'запускается…' : 'Спросить Claude...';
    }
    if (sendBtn) sendBtn.disabled = spawning;
    if (stopBtn) updateCopilotStopButton(stopBtn);
}

function updateCopilotStopButton(stopBtn) {
    const stopping = copilotState.stopPendingId !== null;
    const meetingSource = views.live.currentMeeting && views.live.currentMeeting.source;
    const conferenceOwned = COPILOT_CONFERENCE_SOURCES.has(meetingSource);
    // Manual Stop kills immediately — "останавливается…" resolves to ⚫
    // within seconds, or the timeout in copilotStopClick reports the
    // stop as lost. Disabled while a stop is already in flight (no
    // duplicate frames) and while there is no manual session to stop.
    stopBtn.textContent = stopping ? 'останавливается…' : 'Stop';
    stopBtn.disabled = stopping
        || copilotState.agentState === 'offline'
        || conferenceOwned;
    stopBtn.title = conferenceOwned
        ? 'Conference Copilot sessions are managed automatically'
        : '';
}

function openCopilotPanel() {
    if (!copilotState.panelOpen && copilotState.agentState !== 'offline') {
        sendCopilotFrame({ type: 'copilot_panel_open' });
    }
    copilotState.panelOpen = true;
    const panel = copilotEl('copilot-panel');
    copilotApplyPanelRect();
    if (panel) panel.style.display = 'flex';
    copilotState.unread = false;
    updateCopilotUnreadDot();
    updateCopilotControls();
    scrollCopilotToBottom();
}

function closeCopilotPanel() {
    copilotState.panelOpen = false;
    const panel = copilotEl('copilot-panel');
    if (panel) panel.style.display = 'none';
    if (copilotState.detachedWindow) copilotState.detachedWindow.close();
}

function toggleCopilotPanel() {
    if (copilotState.panelOpen) {
        closeCopilotPanel();
    } else {
        openCopilotPanel();
    }
}

// --- Copilot panel place: moving, resizing, detaching ---

const COPILOT_PANEL_RECT_KEY = 'recog.copilot-panel.rect';
const COPILOT_PANEL_RECT_SIDES = ['left', 'top', 'width', 'height'];
const COPILOT_PANEL_MARGIN = 8;
const COPILOT_PANEL_MIN_WIDTH = 300;
const COPILOT_PANEL_MIN_HEIGHT = 320;
const COPILOT_PANEL_KEY_STEPS = {
    ArrowLeft: [-15, 0],
    ArrowRight: [15, 0],
    ArrowUp: [0, -15],
    ArrowDown: [0, 15]
};

function copilotViewport() {
    return { width: window.innerWidth, height: window.innerHeight };
}

function copilotDefaultPanelRect(viewport) {
    const width = Math.min(420, viewport.width - 48);
    const height = Math.round(viewport.height * 0.7);
    return { left: viewport.width - width - 24, top: viewport.height - height - 24, width, height };
}

// What is shown: fully inside the window, never smaller than the minimum
// unless the window itself is.
function copilotFitPanelRect(rect, viewport) {
    const width = Math.min(Math.max(rect.width, COPILOT_PANEL_MIN_WIDTH), viewport.width - 2 * COPILOT_PANEL_MARGIN);
    const height = Math.min(Math.max(rect.height, COPILOT_PANEL_MIN_HEIGHT), viewport.height - 2 * COPILOT_PANEL_MARGIN);
    return {
        left: Math.min(Math.max(rect.left, COPILOT_PANEL_MARGIN), viewport.width - COPILOT_PANEL_MARGIN - width),
        top: Math.min(Math.max(rect.top, COPILOT_PANEL_MARGIN), viewport.height - COPILOT_PANEL_MARGIN - height),
        width,
        height
    };
}

// `edge` is any of n, s, w, e, as in the handles' data-edge. The opposite edge stays.
function copilotResizedPanelRect(rect, edge, dx, dy, viewport) {
    const right = rect.left + rect.width;
    const bottom = rect.top + rect.height;
    let { left, top, width, height } = rect;
    if (edge.includes('e')) {
        width = Math.min(Math.max(rect.width + dx, COPILOT_PANEL_MIN_WIDTH), viewport.width - COPILOT_PANEL_MARGIN - rect.left);
    }
    if (edge.includes('w')) {
        left = Math.max(Math.min(rect.left + dx, right - COPILOT_PANEL_MIN_WIDTH), COPILOT_PANEL_MARGIN);
        width = right - left;
    }
    if (edge.includes('s')) {
        height = Math.min(Math.max(rect.height + dy, COPILOT_PANEL_MIN_HEIGHT), viewport.height - COPILOT_PANEL_MARGIN - rect.top);
    }
    if (edge.includes('n')) {
        top = Math.max(Math.min(rect.top + dy, bottom - COPILOT_PANEL_MIN_HEIGHT), COPILOT_PANEL_MARGIN);
        height = bottom - top;
    }
    return { left, top, width, height };
}

// An empty edge moves the whole panel.
function copilotDraggedPanelRect(rect, edge, dx, dy, viewport) {
    if (edge) return copilotResizedPanelRect(rect, edge, dx, dy, viewport);
    return copilotFitPanelRect({ ...rect, left: rect.left + dx, top: rect.top + dy }, viewport);
}

function copilotShownPanelRect() {
    const viewport = copilotViewport();
    return copilotFitPanelRect(copilotState.panelRect || copilotDefaultPanelRect(viewport), viewport);
}

function copilotApplyPanelRect() {
    const panel = copilotEl('copilot-panel');
    if (!panel || copilotState.detachedWindow) return;
    const rect = copilotShownPanelRect();
    for (const side of COPILOT_PANEL_RECT_SIDES) {
        panel.style[side] = `${rect[side]}px`;
    }
}

function isCopilotPanelRect(value) {
    if (!value) return false;
    for (const side of COPILOT_PANEL_RECT_SIDES) {
        if (!Number.isFinite(value[side])) return false;
    }
    return true;
}

function copilotReadSavedPanelRect() {
    try {
        const saved = JSON.parse(localStorage.getItem(COPILOT_PANEL_RECT_KEY));
        return isCopilotPanelRect(saved) ? saved : null;
    } catch (_) {
        return null;  // Unreadable or disabled storage: the default place will do.
    }
}

function copilotSavePanelRect() {
    if (!copilotState.panelRect) return;
    try {
        localStorage.setItem(COPILOT_PANEL_RECT_KEY, JSON.stringify(copilotState.panelRect));
    } catch (_) { /* Storage may be disabled. */ }
}

function copilotPanelPointerDown(event) {
    if (event.button !== 0 || copilotState.detachedWindow || event.target.closest('button')) return;
    const handle = event.target.closest('.copilot-resize-handle, .copilot-panel-header');
    if (!handle) return;
    handle.setPointerCapture(event.pointerId);
    handle.classList.add('dragging');
    copilotState.panelGesture = {
        handle,
        pointerId: event.pointerId,
        edge: handle.dataset.edge || '',
        startX: event.clientX,
        startY: event.clientY,
        rect: copilotShownPanelRect()
    };
}

function copilotPanelPointerMove(event) {
    const gesture = copilotState.panelGesture;
    if (!gesture || event.pointerId !== gesture.pointerId) return;
    copilotState.panelRect = copilotDraggedPanelRect(
        gesture.rect,
        gesture.edge,
        event.clientX - gesture.startX,
        event.clientY - gesture.startY,
        copilotViewport()
    );
    copilotApplyPanelRect();
}

function copilotPanelGestureEnd() {
    const gesture = copilotState.panelGesture;
    if (!gesture) return;
    gesture.handle.classList.remove('dragging');
    copilotState.panelGesture = null;
    copilotSavePanelRect();
}

function copilotPanelKeyDown(event) {
    const step = COPILOT_PANEL_KEY_STEPS[event.key];
    if (!step || event.target !== event.currentTarget || copilotState.detachedWindow) return;
    event.preventDefault();
    copilotState.panelRect = copilotDraggedPanelRect(
        copilotShownPanelRect(),
        event.shiftKey ? 'se' : '',
        step[0],
        step[1],
        copilotViewport()
    );
    copilotApplyPanelRect();
    copilotSavePanelRect();
}

function syncCopilotDetachControls() {
    const detached = Boolean(copilotState.detachedWindow);
    const button = copilotEl('copilot-detach-btn');
    button.hidden = !window.documentPictureInPicture;
    button.textContent = detached ? 'Вернуть' : 'Открепить';
    button.title = detached ? 'Вернуть панель на страницу' : 'Отдельное окно поверх других вкладок и приложений';
    copilotEl('copilot-panel-header').tabIndex = detached ? -1 : 0;
}

function copyCopilotPageStyles(target) {
    for (const source of document.querySelectorAll('link[rel="stylesheet"]')) {
        const link = target.createElement('link');
        link.rel = 'stylesheet';
        link.href = source.href;
        target.head.append(link);
    }
}

async function detachCopilotPanel() {
    const panel = copilotEl('copilot-panel');
    const { width, height } = panel.getBoundingClientRect();
    let floating;
    try {
        floating = await window.documentPictureInPicture.requestWindow({ width, height });
    } catch (error) {
        appendCopilotMessage({ kind: 'error', text: `Не удалось открепить окно: ${error.message}` });
        return;
    }
    copyCopilotPageStyles(floating.document);
    floating.document.body.append(panel);
    floating.addEventListener('pagehide', reattachCopilotPanel);
    copilotState.detachedWindow = floating;
    panel.classList.add('copilot-panel-detached');
    for (const side of COPILOT_PANEL_RECT_SIDES) {
        panel.style[side] = '';
    }
    syncCopilotDetachControls();
    scrollCopilotToBottom();
    if (!views.live.ws) views.live.connect();
}

// Fires however the window goes away: our buttons, or the browser's own
// close and "back to tab", which is why this and not the buttons returns the panel.
function reattachCopilotPanel() {
    const panel = copilotEl('copilot-panel');
    copilotState.detachedWindow = null;
    panel.classList.remove('copilot-panel-detached');
    document.body.append(panel);
    copilotApplyPanelRect();
    syncCopilotDetachControls();
    scrollCopilotToBottom();
    if (window.location.hash.slice(1) !== '/live') views.live.disconnect();
}

async function copilotDetachClick() {
    if (copilotState.detachedWindow) {
        copilotState.detachedWindow.close();
        return;
    }
    await detachCopilotPanel();
}

function copilotButtonClick() {
    // Chip ⚫ and no spawn in flight: open the panel and send exactly one
    // spawn request. Otherwise the button just toggles the panel.
    if (copilotState.agentState === 'offline' && !copilotState.spawnPendingId) {
        openCopilotPanel();
        const requestId = generateCopilotRequestId();
        if (!sendCopilotFrame({ type: 'copilot_spawn_request', request_id: requestId })) {
            appendCopilotMessage({
                kind: 'error',
                text: 'Bridge offline: сообщение не отправлено.'
            });
            return;
        }
        copilotState.spawnPendingId = requestId;
        updateCopilotControls();
        return;
    }
    toggleCopilotPanel();
}

function copilotStopClick() {
    if (copilotState.stopPendingId) return;
    const requestId = generateCopilotRequestId();
    if (!sendCopilotFrame({ type: 'copilot_stop_request', request_id: requestId })) {
        appendCopilotMessage({
            kind: 'error',
            text: 'Bridge offline: сообщение не отправлено.'
        });
        return;
    }
    copilotState.stopPendingId = requestId;
    updateCopilotControls();
    setTimeout(() => {
        if (copilotState.stopPendingId !== requestId) return;
        copilotState.stopPendingId = null;
        updateCopilotControls();
        appendCopilotMessage({
            kind: 'error',
            text: 'Stop не подтверждён за 15 с — запрос, похоже, потерялся. Попробуйте ещё раз.'
        });
    }, COPILOT_STOP_CONFIRM_TIMEOUT_MS);
}

// Last ≤15 non-event rows of the live transcript, in the ws_api.js wire
// shape ({speaker, text, timestamp, segment_id}).
function buildCopilotTranscriptWindow() {
    const segments = Array.isArray(views.live.segments) ? views.live.segments : [];
    return segments
        .filter((s) => s && !s.event_type)
        .slice(-COPILOT_TRANSCRIPT_WINDOW_SIZE)
        .map((s) => ({
            speaker: s.speaker || '',
            text: s.text || '',
            timestamp: s.ts_display || '',
            segment_id: s.id || 0
        }));
}

function copilotQuestionFrame(requestId, text, imageCount) {
    const meeting = views.live.currentMeeting;
    const frame = {
        type: 'copilot_chat_message',
        request_id: requestId,
        text: text,
        meeting_id: (meeting && meeting.id) || null,
        meeting_title: (meeting && meeting.title) || null,
        transcript_window: buildCopilotTranscriptWindow(),
        created_at: Date.now()
    };
    if (imageCount > 0) frame.image_count = imageCount;
    return frame;
}

// The user's bubble and Claude's placeholder of a question, and its pending entry.
function addCopilotPlaceholders(requestId, text, images = []) {
    const question = { kind: 'user', text: text, request_id: requestId };
    if (images.length > 0) {
        question.image_count = images.length;
        question.previews = images.map(
            image => image.preview
        );
    }
    const userId = appendCopilotMessage(question);
    const assistantId = appendCopilotMessage({
        kind: 'assistant',
        text: 'Жду ответа Claude…',
        request_id: requestId,
        status: 'working'
    });
    copilotState.pending.set(requestId, { userId, assistantId, createdAt: Date.now(), imageCount: images.length });
}

function copilotBridgeOfflineBubble() {
    appendCopilotMessage({
        kind: 'error',
        text: 'Bridge offline: сообщение не отправлено.'
    });
}

function submitCopilotChat() {
    const input = copilotEl('copilot-input');
    if (!input || input.disabled) return;
    const text = (input.value || '').trim();
    if (CopilotImages.count() > 0) {
        submitCopilotImages(input, text);
        return;
    }
    if (!text) return;

    const requestId = generateCopilotRequestId();
    if (!sendCopilotFrame(copilotQuestionFrame(requestId, text, 0))) {
        // WS not OPEN: error bubble, input untouched, no pending entry.
        copilotBridgeOfflineBubble();
        return;
    }
    addCopilotPlaceholders(requestId, text);
    input.value = '';
}

// A question with images: its placeholder first, so that a reply or a failure has
// its bubble, then its parts and the question, all on the socket they started on.
// The text may be empty: the images are the question.
function submitCopilotImages(input, text) {
    const ws = views.live.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) {
        copilotBridgeOfflineBubble();
        return;
    }
    if (!CopilotImages.allowed()) {
        appendCopilotMessage({ kind: 'error', text: CopilotImages.STALE_SERVICES });
        return;
    }
    // Taken now, a picture still being prepared would go with the next question.
    if (CopilotImages.preparing()) {
        appendCopilotMessage({ kind: 'error', text: CopilotImages.PREPARING });
        return;
    }
    const images = CopilotImages.take();
    const requestId = generateCopilotRequestId();
    addCopilotPlaceholders(requestId, text, images);
    input.value = '';
    void deliverCopilotImages(ws, requestId, copilotQuestionFrame(requestId, text, images.length), images);
}

async function deliverCopilotImages(ws, requestId, frame, images) {
    let sent = false;
    try {
        sent = await CopilotImages.send(requestId, images, ws);
    } catch (error) {
        console.error('[copilot] images not sent', error);
    }
    if (!sent || ws.readyState !== WebSocket.OPEN) {
        copilotFailPlaceholder(requestId, CopilotImages.LOST);
        return;
    }
    ws.send(JSON.stringify(frame));
    setTimeout(
        () => copilotCheckImagesRelayed(requestId),
        CopilotImages.ECHO_TIMEOUT_MS
    );
}

// The bridge echoes a question it delivered, with the count of the images it
// relayed; an older bridge drops the images and sends no count.
function copilotCheckImagesRelayed(requestId) {
    const pending = copilotState.pending.get(requestId);
    if (pending && pending.imageCount && !pending.imagesRelayed) {
        // The bridge holds the question until the replacement agent connects.
        if (pending.readyTimeoutMs) {
            setTimeout(() => copilotCheckImagesRelayed(requestId), pending.readyTimeoutMs);
            pending.readyTimeoutMs = 0;
            return;
        }
        copilotFailPlaceholder(requestId, CopilotImages.NOT_RELAYED);
    }
}

function copilotNoteImagesEcho(data) {
    const pending = copilotState.pending.get(data.request_id);
    if (!pending || !pending.imageCount) return;
    if (data.image_count === pending.imageCount) {
        pending.imagesRelayed = true;
    } else {
        copilotFailPlaceholder(data.request_id, CopilotImages.NOT_RELAYED);
    }
}

// A frame of the shared dialog: live or replayed, each is shown once. A frontend
// service not yet restarted after an update serves this file but sends no ids.
function handleCopilotDialogFrame(frame) {
    if (frame.dialog_id) {
        if (copilotState.seenDialogIds.has(frame.dialog_id)) return;
        copilotState.seenDialogIds.add(frame.dialog_id);
    }
    if (frame.type === 'copilot_chat_echo') {
        handleCopilotChatEcho(frame);
    } else {
        handleCopilotReply(frame);
    }
}

// The first question after an idle period may already be on screen when the
// bridge starts the new dialog. Preserve its placeholder and pasted previews.
function resetCopilotDialog(frame) {
    if (frame.dialog_id && frame.dialog_id === copilotState.lastReset) return;
    copilotState.lastReset = frame.dialog_id;
    for (const [id, pending] of copilotState.pending) {
        // An open or another tab's question can trigger the reset while this
        // tab's first question is already in transit.
        if (frame.request_id == null || (pending.echoed && id !== frame.request_id)) {
            copilotState.pending.delete(id);
        }
    }
    copilotState.messages = copilotState.messages.filter(msg => copilotState.pending.has(msg.request_id));
    copilotState.seenDialogIds.clear();
    copilotState.unread = false;
    updateCopilotUnreadDot();
    const el = getCopilotMessagesEl();
    if (el) el.innerHTML = '<div class="copilot-empty">Сообщений пока нет.</div>';
    for (const msg of copilotState.messages) renderCopilotMessage(msg);
}

// Replayed frames were read elsewhere or earlier: the dot stays as it was.
function handleCopilotHistory(data) {
    const unread = copilotState.unread;
    for (const frame of data.frames) {
        handleCopilotDialogFrame(frame);
    }
    copilotState.unread = unread;
    updateCopilotUnreadDot();
}

function copilotQuestionShown(requestId) {
    for (const msg of copilotState.messages) {
        if (msg.kind === 'user' && msg.request_id === requestId) return true;
    }
    return false;
}

// A question asked elsewhere. Its reply arrives as an ordinary append, since
// only the asking tab holds a placeholder; this tab's own question is on screen.
function handleCopilotChatEcho(data) {
    const pending = copilotState.pending.get(data.request_id);
    if (pending) pending.echoed = true;
    copilotNoteImagesEcho(data);
    if (copilotQuestionShown(data.request_id)) return;
    const question = {
        kind: 'user',
        text: data.text,
        request_id: data.request_id,
        time: copilotTimeDisplay(data.created_at)
    };
    if (Number.isInteger(data.image_count) && data.image_count > 0) question.image_count = data.image_count;
    appendCopilotMessage(question);
}

function handleCopilotReply(data) {
    const requestId = data && data.request_id;
    const replyText = (data && (data.text || data.message)) || '';
    const kind = data && data.kind === 'proactive' ? 'proactive' : 'assistant';
    const time = copilotTimeDisplay(data.created_at);

    if (kind === 'proactive') {
        appendCopilotMessage({
            kind: 'proactive',
            text: replyText,
            request_id: requestId || null,
            time
        });
        return;
    }

    const pending = requestId ? copilotState.pending.get(requestId) : null;
    if (pending) {
        // Resolve the placeholder in place — no reorder.
        updateCopilotMessage(pending.assistantId, {
            kind: 'assistant',
            text: replyText,
            status: 'done',
            time
        });
        copilotState.pending.delete(requestId);
        noteCopilotUnread('assistant');
        return;
    }
    // Unknown request_id (e.g. extension-authored): append, never drop.
    appendCopilotMessage({
        kind: 'assistant',
        text: replyText,
        request_id: requestId || null,
        time
    });
}

// Drives the agent chip only — never touches per-request placeholders.
// Unknown values leave the chip unchanged.
function handleCopilotAgentState(next) {
    if (!COPILOT_AGENT_CHIP[next]) return;
    copilotState.agentState = next;
    // Spawn has no ack: pending clears once the chip leaves offline.
    if (copilotState.spawnPendingId && next !== 'offline') {
        copilotState.spawnPendingId = null;
    }
    // Stop is done only when the chip reaches offline.
    if (copilotState.stopPendingId && next === 'offline') {
        copilotState.stopPendingId = null;
    }
    updateCopilotChips();
    updateCopilotControls();
}

// A per-request failure of this tab: the spawn or stop click it answers
// becomes clickable again (retry affordance), or the chat placeholder it
// answers shows the failure. False when no request of this tab matches.
function copilotFailRequest(requestId, text, placeholderText) {
    if (!requestId) return false;
    if (requestId === copilotState.spawnPendingId) {
        copilotState.spawnPendingId = null;
    } else if (requestId === copilotState.stopPendingId) {
        copilotState.stopPendingId = null;
    } else {
        return copilotFailPlaceholder(requestId, placeholderText || text);
    }
    updateCopilotControls();
    appendCopilotMessage({ kind: 'error', text });
    return true;
}

function copilotFailPlaceholder(requestId, text) {
    const pending = copilotState.pending.get(requestId);
    if (!pending) return false;
    updateCopilotMessage(pending.assistantId, {
        kind: 'error',
        text,
        status: 'error',
        time: copilotNowDisplay()
    });
    copilotState.pending.delete(requestId);
    return true;
}

function handleCopilotAgentStateFrame(data) {
    // Every agent-state frame of a bridge that relays pasted images says so: a bridge
    // that came up after this tab's init brings the word here, an older one its lack.
    CopilotImages.setAllowed(data.chat_images);
    handleCopilotAgentState(data.agent_state);
}

function handleCopilotChannelConnected() {
    // Channel-level recovery signal — no dedicated indicator in the
    // webapp panel; must not fall through to placeholder handling.
}

function handleCopilotConferenceActive(data) {
    // Spawn rejected: the bridge refuses manual spawn while a
    // conference meeting is active.
    if (data.request_id) {
        if (data.request_id !== copilotState.spawnPendingId) return;
        copilotState.spawnPendingId = null;
        updateCopilotControls();
    }
    appendCopilotMessage({ kind: 'status', text: 'занято конференцией' });
}

function handleCopilotManualPreempted() {
    appendCopilotMessage({ kind: 'status', text: 'сессия переключена на конференцию' });
}

function handleCopilotLinkDown(data, status) {
    const label = status === 'bridge_disconnected' ? 'Bridge offline' : 'Supervisor offline';
    if (copilotFailRequest(data.request_id, `${label}: запрос не доставлен.`, `${label}: сообщение не доставлено.`)) {
        return;
    }
    // Another tab's request-scoped failure.
    if (data.request_id) return;
    appendCopilotMessage({ kind: 'error', text: `${label}: запрос не доставлен.` });
}

function handleCopilotChannelDown(data) {
    const text = 'Channel offline: Claude не подключён.';
    // Defensive: a per-request frame carrying a spawn/stop id must not
    // leave the input bricked at 'запускается…'/'останавливается…'.
    if (copilotFailRequest(data.request_id, text)) return;
    if (data.request_id) {
        // Another tab's per-request echo fanned out through the shared
        // subscriber socket — nothing of ours to resolve, drop it.
        return;
    }
    if (copilotState.pending.size > 0) {
        // Channel died mid-flight with no specific request_id: flip
        // every stranded placeholder instead of one vague bubble.
        for (const requestId of [...copilotState.pending.keys()]) {
            copilotFailPlaceholder(requestId, text);
        }
        return;
    }
    appendCopilotMessage({ kind: 'error', text });
}

function handleCopilotError(data) {
    const message = data.message || 'Claude не смог ответить.';
    // Defensive: same spawn/stop unbricking as bridge/supervisor errors.
    if (!copilotFailRequest(data.request_id, message)) {
        appendCopilotMessage({ kind: 'error', text: message });
    }
}

function handleCopilotDone(data) {
    // No-op if the reply already landed (pending gone by then).
    const pending = data.request_id ? copilotState.pending.get(data.request_id) : null;
    if (pending) {
        updateCopilotMessage(pending.assistantId, {
            kind: 'status',
            text: data.message || 'Запрос завершён без ответа.',
            status: 'done',
            time: copilotNowDisplay()
        });
        copilotState.pending.delete(data.request_id);
    }
}

// queued / working / unknown per-request status: mutate the matching
// placeholder only; no bubble is created without a pending match.
function handleCopilotRequestProgress(data, status) {
    const pending = data.request_id ? copilotState.pending.get(data.request_id) : null;
    if (pending) {
        updateCopilotMessage(pending.assistantId, {
            status: status,
            text: status === 'working' ? 'Claude думает…' : `Status: ${status}`,
            time: copilotNowDisplay()
        });
    }
}

function handleCopilotAgentWait(data) {
    const pending = copilotState.pending.get(data.request_id);
    if (!pending) return;
    pending.readyTimeoutMs = data.ready_timeout_ms;
    updateCopilotMessage(pending.assistantId, { status: 'working', text: 'Запускается новый диалог…' });
}

const COPILOT_STATUS_HANDLERS = new Map([
    ['waiting_for_agent', handleCopilotAgentWait],
    ['agent_state', handleCopilotAgentStateFrame],
    ['channel_connected', handleCopilotChannelConnected],
    ['conference_active', handleCopilotConferenceActive],
    ['manual_preempted', handleCopilotManualPreempted],
    ['bridge_disconnected', handleCopilotLinkDown],
    ['supervisor_disconnected', handleCopilotLinkDown],
    ['channel_disconnected', handleCopilotChannelDown],
    ['error', handleCopilotError],
    ['done', handleCopilotDone]
]);

function handleCopilotStatus(data) {
    const frame = data || {};
    const status = frame.status || 'unknown';
    const handler = COPILOT_STATUS_HANDLERS.get(status) || handleCopilotRequestProgress;
    handler(frame, status);
}

// WS closed (view switch or connection drop): a reply broadcast while this
// tab's socket is closed is permanently lost (no replay), so flip every
// in-flight placeholder to an error and reset spawn/stop pending state.
// Idempotent — views.live.disconnect() closing the ws also fires onclose,
// and the second run finds nothing pending.
function copilotHandleWsClosed() {
    if (copilotState.pending.size === 0
            && !copilotState.spawnPendingId
            && !copilotState.stopPendingId) {
        return;
    }
    copilotState.pending.forEach((p) => {
        if (p && p.assistantId) {
            updateCopilotMessage(p.assistantId, {
                kind: 'error',
                text: 'Bridge offline: соединение прервано.',
                status: 'error',
                time: copilotNowDisplay()
            });
        }
    });
    copilotState.pending.clear();
    if (copilotState.spawnPendingId) {
        appendCopilotMessage({
            kind: 'error',
            text: 'Bridge offline: результат запуска неизвестен.'
        });
    }
    if (copilotState.stopPendingId) {
        appendCopilotMessage({
            kind: 'error',
            text: 'Bridge offline: результат остановки неизвестен.'
        });
    }
    copilotState.spawnPendingId = null;
    copilotState.stopPendingId = null;
    updateCopilotControls();
}

function initCopilotPanel() {
    const input = document.getElementById('copilot-input');
    if (input) {
        input.addEventListener('keydown', (e) => {
            if (e.isComposing) return;
            if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault();
                submitCopilotChat();
            }
        });
        input.addEventListener('paste', CopilotImages.onPaste);
    }
    copilotState.panelRect = copilotReadSavedPanelRect();
    bindCopilotPanelEvents();
    syncCopilotDetachControls();
}

// Listeners, not onclick attributes: an attribute's handler is compiled in the
// document its element is in, and the floating window has none of these functions.
function bindCopilotPanelEvents() {
    const panel = document.getElementById('copilot-panel');
    panel.addEventListener('pointerdown', copilotPanelPointerDown);
    panel.addEventListener('pointermove', copilotPanelPointerMove);
    panel.addEventListener('lostpointercapture', copilotPanelGestureEnd);
    document.getElementById('copilot-panel-header').addEventListener('keydown', copilotPanelKeyDown);
    document.getElementById('copilot-detach-btn').addEventListener('click', copilotDetachClick);
    document.getElementById('copilot-stop-btn').addEventListener('click', copilotStopClick);
    document.getElementById('copilot-close-btn').addEventListener('click', closeCopilotPanel);
    document.getElementById('copilot-send-btn').addEventListener('click', submitCopilotChat);
    window.addEventListener('resize', copilotApplyPanelRect);
}


// --- Segment Audio Playback ---

let currentAudio = null;
let currentPlayButton = null;
let currentAudioUrl = null;
let audioLoadingFor = null;  // Track which segment is loading to prevent race conditions

async function playSegmentAudio(meetingId, segmentIndex, buttonEl) {
    if (!meetingId) return;

    // If already loading for this button, ignore
    if (audioLoadingFor === buttonEl) {
        return;
    }

    // If already playing this segment, stop it
    if (currentAudio && currentPlayButton === buttonEl) {
        stopAudio();
        return;
    }

    // Stop any currently playing audio
    stopAudio();

    // Mark as loading for this button
    audioLoadingFor = buttonEl;

    // Update button to loading state
    buttonEl.classList.add('loading');
    buttonEl.disabled = true;

    try {
        const audioApiUrl = `/api/meetings/${meetingId}/audio/${segmentIndex}`;
        const response = await fetch(audioApiUrl);

        // Check if we're still supposed to be loading for this button
        if (audioLoadingFor !== buttonEl) {
            return;  // Another click happened, abort
        }

        const audioBlob = await readSegmentAudio(response);

        // Check again after blob load
        if (audioLoadingFor !== buttonEl) {
            return;
        }

        await startSegmentAudio(buttonEl, audioBlob);

    } catch (e) {
        failSegmentAudio(buttonEl, e);
    }
}

// A load or start of this button's segment failed. A load another segment has
// taken over was already reset by stopAudio(): its failure must not stop the new
// playback or report an error for audio the user left.
function failSegmentAudio(buttonEl, error) {
    if (audioLoadingFor !== buttonEl && currentPlayButton !== buttonEl) {
        return;
    }
    audioLoadingFor = null;
    stopAudio();
    buttonEl.classList.remove('loading');
    buttonEl.disabled = false;
    showNotification(`Audio error: ${error.message}`, 'error');
}

async function readSegmentAudio(response) {
    if (!response.ok) {
        const error = await response.json().catch(() => ({}));
        throw new Error(error.detail || 'Failed to load audio');
    }
    return response.blob();
}

// The loaded segment starts playing; its button becomes the stop button.
async function startSegmentAudio(buttonEl, audioBlob) {
    const audioObjectUrl = URL.createObjectURL(audioBlob);

    currentAudio = new Audio(audioObjectUrl);
    currentAudioUrl = audioObjectUrl;
    currentPlayButton = buttonEl;
    audioLoadingFor = null;

    // Update button to playing state
    buttonEl.classList.remove('loading');
    buttonEl.classList.add('playing');
    buttonEl.innerHTML = `
        <svg class="stop-icon" viewBox="0 0 24 24" width="16" height="16">
            <rect x="6" y="6" width="12" height="12" fill="currentColor"/>
        </svg>
    `;
    buttonEl.disabled = false;

    // Highlight the segment
    const segmentEl = buttonEl.closest('.transcript-segment');
    if (segmentEl) {
        segmentEl.classList.add('segment-playing');
    }

    currentAudio.onended = () => {
        stopAudio();
    };

    currentAudio.onerror = () => {
        stopAudio();
        showNotification('Audio playback failed', 'error');
    };

    await currentAudio.play();
}

function stopAudio() {
    // An abandoned load never reaches its own reset, so its button is reset here.
    if (audioLoadingFor) {
        audioLoadingFor.classList.remove('loading');
        audioLoadingFor.disabled = false;
    }
    audioLoadingFor = null;

    if (currentAudio) {
        currentAudio.pause();
        currentAudio.onended = null;
        currentAudio.onerror = null;
        currentAudio = null;
    }

    // Revoke object URL to free memory
    if (currentAudioUrl) {
        URL.revokeObjectURL(currentAudioUrl);
        currentAudioUrl = null;
    }

    if (currentPlayButton) {
        currentPlayButton.classList.remove('playing', 'loading');
        currentPlayButton.innerHTML = `
            <svg class="play-icon" viewBox="0 0 24 24" width="16" height="16">
                <polygon points="5,3 19,12 5,21" fill="currentColor"/>
            </svg>
        `;

        // Remove playing highlight from segment
        const segmentEl = currentPlayButton.closest('.transcript-segment');
        if (segmentEl) {
            segmentEl.classList.remove('segment-playing');
        }

        currentPlayButton = null;
    }
}


// --- Utilities ---

function formatDuration(seconds) {
    const h = Math.floor(seconds / 3600);
    const m = Math.floor((seconds % 3600) / 60);
    const s = seconds % 60;

    if (h > 0) {
        return `${h}h ${m}m`;
    } else if (m > 0) {
        return `${m}m ${s}s`;
    }
    return `${s}s`;
}

function escapeHtml(text) {
    const div = document.createElement('div');
    div.textContent = text;
    return div.innerHTML;
}

function escapeJsString(str) {
    return String(str).replace(/\\/g, '\\\\').replace(/'/g, "\\'")
        .replace(/&/g, '&amp;').replace(/"/g, '&quot;');
}

function formatDate(isoString) {
    if (!isoString) return '';
    const date = new Date(isoString);
    return date.toLocaleDateString('ru-RU', {
        day: '2-digit',
        month: '2-digit',
        year: 'numeric',
        hour: '2-digit',
        minute: '2-digit'
    });
}

function escapeRegex(str) {
    return str.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function highlightSearch(text, term) {
    if (!term) return escapeHtml(text);
    const escaped = escapeHtml(text);
    const regex = new RegExp(`(${escapeRegex(term)})`, 'gi');
    return escaped.replace(regex, '<mark>$1</mark>');
}

// Fallback when an alias lookup misses while privacy is on. Fail closed to a
// generic label rather than leaking the real speaker name.
const PRIVACY_ALIAS_FALLBACK = 'speaker_?';

// The server owns the shared preference used by Copy/Export and Copilot MCP.
// localStorage is a display cache and a migration source for older installs.
let privacyReady = false;
let privacySaving = false;
let privacyGeneration = 0;

function syncPrivacyButtons() {
    const on = views.meeting.privacyMode;
    for (const id of ['privacy-mode-btn', 'live-privacy-btn']) {
        const btn = document.getElementById(id);
        if (btn) {
            btn.classList.toggle('active', on);
            btn.setAttribute('aria-pressed', String(on));
            btn.disabled = !privacyReady || privacySaving;
        }
    }
}

function applyPrivacyState(state) {
    privacyGeneration++;
    views.meeting.privacyMode = state.enabled;
    localStorage.setItem('meetingPrivacyMode', state.enabled);
    privacyReady = true;
    syncPrivacyButtons();
}

async function privacyRequest(enabled) {
    const options = enabled === undefined ? {} : {
        method: 'PUT', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ enabled }),
    };
    const response = await fetch('/api/privacy', options);
    if (!response.ok) throw new Error('Не удалось синхронизировать Privacy с Copilot MCP.');
    return response.json();
}

async function loadPrivacy() {
    if (privacySaving) return;
    const generation = ++privacyGeneration;
    try {
        let state = await privacyRequest();
        if (generation !== privacyGeneration) return;
        if (!state.configured && views.meeting.privacyMode) state = await privacyRequest(true);
        if (generation !== privacyGeneration) return;
        applyPrivacyState(state);
    } catch (error) {
        if (generation !== privacyGeneration) return;
        privacyReady = false;
        syncPrivacyButtons();
        console.error(error);
    }
}

async function togglePrivacy() {
    if (!privacyReady || privacySaving) return;
    privacySaving = true;
    privacyGeneration++;
    syncPrivacyButtons();
    try {
        applyPrivacyState(await privacyRequest(!views.meeting.privacyMode));
    } catch (error) {
        alert(error.message);
    } finally {
        privacySaving = false;
        syncPrivacyButtons();
    }
}

// Build speaker -> speaker_N aliases in order of first appearance. System event
// rows (event_type) are not speakers and are excluded from numbering.
function buildSpeakerAliasMap(segments) {
    const map = new Map();
    let n = 0;
    for (const seg of segments) {
        if (seg.event_type) continue;
        const key = seg.speaker_id || seg.speaker;
        if (key == null) continue;
        if (!map.has(key)) map.set(key, `speaker_${n++}`);
    }
    return map;
}

// Resolve a group's display name, anonymizing via the alias map when privacy is on.
function privacyName(group, alias) {
    if (!alias) return group.speaker;
    return alias.get(group.speaker_id || group.speaker) ?? PRIVACY_ALIAS_FALLBACK;
}

// Shared markdown builder for Copy and Export. When privacy is on, speaker
// names are replaced with speaker_0, speaker_1, ... consistently.
function buildMeetingMarkdown(meeting, privacy) {
    const date = new Date(meeting.meta.created_at);
    const dateStr = date.toLocaleDateString('ru-RU', {
        day: 'numeric',
        month: 'long',
        year: 'numeric'
    });

    let md = `# ${meeting.meta.title || 'Untitled Meeting'}\n\n`;
    md += `**Date:** ${dateStr}\n\n`;
    md += `---\n\n`;

    const alias = privacy ? buildSpeakerAliasMap(meeting.segments) : null;
    const grouped = meeting.groupSegments(meeting.segments);
    for (const group of grouped) {
        if (group.event_type) {
            md += `*[${group.ts_display}] ${group.text}*\n\n`;
        } else {
            md += `**${privacyName(group, alias)}** *[${group.ts_display}]*: ${group.text}\n\n`;
        }
    }
    return md;
}

// Shared markdown builder for the live view's Copy / Download. Event rows stay
// as italic system lines; speaker rows honor the same privacy alias map.
function buildLiveMarkdown(segments, title, privacy) {
    const dateStr = new Date().toLocaleDateString('ru-RU', {
        day: 'numeric',
        month: 'long',
        year: 'numeric'
    });

    let md = `# ${title}\n\n`;
    md += `**Date:** ${dateStr}\n\n`;
    md += `---\n\n`;

    const alias = privacy ? buildSpeakerAliasMap(segments) : null;
    const grouped = views.meeting.groupSegments(segments);
    for (const group of grouped) {
        if (group.event_type) {
            md += `*[${group.ts_display}] ${group.text}*\n\n`;
        } else {
            md += `**${privacyName(group, alias)}** *[${group.ts_display}]*: ${group.text}\n\n`;
        }
    }
    return md;
}

function copyToClipboard() {
    const meeting = views.meeting;
    if (!meeting.meta || !meeting.segments) return;

    const md = buildMeetingMarkdown(meeting, meeting.privacyMode);

    navigator.clipboard.writeText(md).then(() => {
        // Show brief feedback
        const btn = document.querySelector('.meeting-actions .btn');
        const originalText = btn.textContent;
        btn.textContent = 'Copied!';
        setTimeout(() => btn.textContent = originalText, 1500);
    }).catch(err => {
        console.error('Copy failed:', err);
    });
}

function copyLiveToClipboard() {
    const segments = views.live.segments;
    if (!segments || segments.length === 0) return;

    const meeting = views.live.currentMeeting;
    const title = meeting?.title || 'Live Transcription';
    const md = buildLiveMarkdown(segments, title, views.meeting.privacyMode);

    navigator.clipboard.writeText(md).then(() => {
        const btn = document.getElementById('copy-live-btn');
        const originalText = btn.textContent;
        btn.textContent = 'Copied!';
        setTimeout(() => btn.textContent = originalText, 1500);
    }).catch(err => {
        console.error('Copy failed:', err);
    });
}

function downloadLiveMarkdown() {
    const segments = views.live.segments;
    if (!segments || segments.length === 0) return;

    const meeting = views.live.currentMeeting;
    const title = meeting?.title || 'Live Transcription';
    const md = buildLiveMarkdown(segments, title, views.meeting.privacyMode);

    const blob = new Blob([md], { type: 'text/markdown' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    const filename = meeting?.id || `live-${Date.now()}`;
    a.download = `${filename}.md`;
    a.click();
    URL.revokeObjectURL(url);
}

function exportMarkdown() {
    const meeting = views.meeting;
    if (!meeting.meta || !meeting.segments) return;

    const md = buildMeetingMarkdown(meeting, meeting.privacyMode);

    // Download
    const blob = new Blob([md], { type: 'text/markdown' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `${meeting.id}.md`;
    a.click();
    URL.revokeObjectURL(url);
}

async function generateTitle() {
    const meeting = views.meeting;
    if (!meeting.id) return;

    const btn = document.querySelector('.btn-generate-title');
    if (!btn) return;

    const originalText = btn.textContent;
    btn.textContent = 'Generating...';
    btn.disabled = true;

    try {
        const result = await api.generateTitle(meeting.id);

        // Update title in UI
        const titleEl = document.getElementById('meeting-title');
        if (titleEl) {
            titleEl.textContent = result.title;
        }

        // Update meta
        meeting.meta.title = result.title;
        meeting.meta.title_source = result.title_source;

        // Re-render meta (button will disappear)
        const metaEl = document.getElementById('meeting-meta');
        views.meeting.renderMeta(meeting.meta, metaEl);

    } catch (e) {
        btn.textContent = 'Error: ' + e.message;
        setTimeout(() => {
            btn.textContent = originalText;
            btn.disabled = false;
        }, 3000);
    }
}


async function deleteMeeting() {
    const meeting = views.meeting;
    if (!meeting.id) return;
    const title = meeting.meta?.title || 'Untitled';
    if (!window.confirm(`Удалить митинг «${title}»? Действие необратимо.`)) return;

    const btn = document.getElementById('delete-meeting-btn');
    if (btn) { btn.textContent = 'Deleting...'; btn.disabled = true; }
    try {
        await api.deleteMeeting(meeting.id);
        showNotification('Митинг удалён', 'success');
        router.navigate('/');
    } catch (e) {
        showNotification('Ошибка удаления: ' + e.message, 'error');
        if (btn) { btn.textContent = 'Delete'; btn.disabled = false; }
    }
}


function showNotification(message, type = 'success') {
    // Simple notification - could be enhanced with a toast library
    const notification = document.createElement('div');
    notification.className = `notification notification-${type}`;
    notification.textContent = message;
    document.body.appendChild(notification);

    setTimeout(() => notification.remove(), 3300);
}


// --- AI Analysis ---

let aiResponses = {};  // Store responses for each provider
let aiProviderNames = {};  // Store provider display names
let activeAiTab = null;
let aiEventSource = null;
let aiModalSession = null;
let aiContentRequest = 0;
let incrementPollTimer = null;
let _incrementState = null;  // Stored increment modal state, including participant selection
const SYSTEM_PARTICIPANT_ID = '__system__';

function stopIncrementPoll() {
    if (incrementPollTimer) {
        clearInterval(incrementPollTimer);
        incrementPollTimer = null;
    }
}

async function analyzeIncrement() {
    const meeting = views.meeting;
    if (!meeting.id) return;
    closeAiModal();
    aiModalSession = {
        meetingId: meeting.id, mode: 'saved', historyRequest: 0,
        historyStatus: 'loading', runStatus: 'idle', providerStates: {}, runError: ''
    };
    aiResponses = {};
    aiProviderNames = {};
    activeAiTab = null;
    document.getElementById('ai-modal').style.display = 'flex';
    renderNewAnalysis();
    switchAiMode('saved');
    await loadAiHistory(true);
}

async function loadAiHistory(selectEmpty = false) {
    const session = aiModalSession;
    if (!session) return;
    const request = ++session.historyRequest;
    session.historyStatus = 'loading';
    const saved = document.getElementById('ai-saved-view');
    saved.querySelector('.modal-tabs').innerHTML = '';
    saved.querySelector('.modal-body').innerHTML = '<div class="loading">Загрузка сохранённых результатов...</div>';
    saved.querySelector('.modal-footer').innerHTML = '<button class="btn" onclick="closeAiModal()">Close</button>';
    const isLatestHistory = () => aiModalSession === session && session.historyRequest === request;
    try {
        const [prompts, increments] = await Promise.all([
            api.getPrompts(), api.getIncrements(session.meetingId)
        ]);
        if (!isLatestHistory()) return;
        session.historyStatus = 'ready';
        showAiHistory(session, saved, increments, prompts, selectEmpty);
    } catch (e) {
        if (!isLatestHistory()) return;
        session.historyStatus = 'error';
        saved.querySelector('.modal-body').innerHTML =
            '<div class="error">Не удалось загрузить сохранённые результаты: ' + escapeHtml(e.message) + '</div>' +
            '<button class="btn" onclick="loadAiHistory()">Повторить загрузку</button>';
    }
}

function showAiHistory(session, saved, increments, prompts, selectEmpty) {
    if (Object.keys(increments).length) {
        showStoredIncrements(session.meetingId, increments, prompts);
    } else {
        saved.querySelector('.modal-body').innerHTML = '<div class="empty">Сохранённых результатов пока нет.</div>';
        // With the AI functions off there is no new analysis to switch to.
        const aiOff = window.recogAiAccess?.level() === 'off';
        if (selectEmpty && session.mode === 'saved' && !aiOff) switchAiMode('new');
    }
}

function switchAiMode(mode) {
    if (!aiModalSession || !['saved', 'new'].includes(mode)) return;
    aiModalSession.mode = mode;
    aiContentRequest++;
    stopIncrementPoll();
    document.querySelectorAll('#ai-modal [data-ai-mode]').forEach(function(btn) {
        btn.classList.toggle('active', btn.dataset.aiMode === mode);
        btn.setAttribute('aria-pressed', String(btn.dataset.aiMode === mode));
    });
    document.getElementById('ai-saved-view').hidden = mode !== 'saved';
    document.getElementById('ai-new-view').hidden = mode !== 'new';
    updateAiRunNotice();
    if (mode === 'saved' && _incrementState) {
        if (_incrementState.needsRefresh) {
            _incrementState.needsRefresh = false;
            switchPromptTab(_incrementState.meetingId, _incrementState.currentPromptId);
        } else if (_incrementState.currentVersion == null) {
            renderMissingIncrement();
        } else if (!_incrementState.content) {
            loadIncrementContent(_incrementState.meetingId, _incrementState.currentPromptId, _incrementState.currentVersion);
        }
    }
}

function updateAiRunNotice() {
    const notice = document.getElementById('ai-run-notice');
    notice.hidden = !aiModalSession || aiModalSession.mode !== 'saved' || aiModalSession.runStatus === 'idle';
    notice.textContent = aiModalSession?.runStatus === 'running'
        ? 'Новый анализ продолжается. Результаты — во вкладке «Новый анализ».'
        : 'Новый анализ завершён. Результаты — во вкладке «Новый анализ».';
}

function renderNewAnalysis() {
    const session = aiModalSession;
    if (!session) return;
    const providers = Object.keys(aiProviderNames);
    document.getElementById('ai-provider-tabs').innerHTML = providers.map(function(provider) {
        return '<button class="tab-btn' + (provider === activeAiTab ? ' active' : '') +
            '" data-provider="' + escapeHtml(provider) + '" onclick="switchAiTab(\'' + escapeJsString(provider) + '\')">' +
            escapeHtml(aiProviderNames[provider]) + '</button>';
    }).join('');
    const content = document.getElementById('ai-new-content');
    content.innerHTML = (session.runError ? '<div class="error">' + escapeHtml(session.runError) + '</div>' : '') +
        (providers.length ? providers.map(function(provider) {
            const state = session.providerStates[provider];
            const answer = aiResponses[provider];
            return '<div id="ai-response-' + escapeHtml(provider) + '" class="ai-tab-content' +
                (provider === activeAiTab ? ' active' : '') + '">' +
                '<div class="increment-result-meta"><span class="increment-model-badge">Model: ' +
                escapeHtml(aiProviderNames[provider]) + '</span></div>' +
                (answer ? '<div class="ai-answer">' + (state.status === 'running' ? '<span class="streaming-indicator">●</span> ' : '') + renderMarkdown(answer) + '</div>' : '') +
                (state.error ? '<div class="error">' + escapeHtml(state.error) + '</div>' :
                    !answer && state.status === 'running' ? '<div class="loading">Анализ...</div>' : '') + '</div>';
        }).join('') : session.runStatus === 'running' ? '<div class="loading">Подключение...</div>' :
            session.runStatus === 'idle' ? '<div class="empty">Нажмите «Запустить анализ», чтобы начать.</div>' : '');
    const button = document.getElementById('ai-run-button');
    button.disabled = session.runStatus === 'running';
    button.textContent = session.runStatus === 'running' ? 'Анализ выполняется...' :
        session.runStatus === 'idle' ? 'Запустить анализ' : 'Запустить заново';
    updateAiRunNotice();
}

function generateIncrementSSE() {
    const session = aiModalSession;
    if (!session || session.runStatus === 'running') return;
    aiResponses = {};
    aiProviderNames = {};
    activeAiTab = null;
    session.providerStates = {};
    session.runStatus = 'running';
    session.runError = '';
    renderNewAnalysis();
    const source = new EventSource(`/api/meetings/${encodeURIComponent(session.meetingId)}/analyze-stream?question=increment`);
    aiEventSource = source;
    source.onmessage = (event) => {
        if (aiModalSession !== session || aiEventSource !== source) return;
        try {
            handleAiStreamEvent(JSON.parse(event.data));
        } catch (e) {
            console.error('Failed to parse SSE event:', e);
        }
    };
    source.onerror = () => {
        if (aiModalSession !== session || aiEventSource !== source) return;
        session.runError = 'Соединение прервано. Полученные результаты показаны ниже; анализ можно запустить заново.';
        finishAiStream();
    };
}

function finishAiStream() {
    if (aiEventSource) aiEventSource.close();
    aiEventSource = null;
    aiModalSession.runStatus = 'complete';
    Object.values(aiModalSession.providerStates).forEach(function(state) { state.status = 'done'; });
    renderNewAnalysis();
}

function showStoredIncrements(meetingId, incrementsByPrompt, prompts) {
    stopIncrementPoll();
    if (!aiModalSession || aiModalSession.meetingId !== meetingId) return;
    const previous = _incrementState;

    // Build prompt name lookup
    const promptNames = {};
    (prompts || []).forEach(function(p) { promptNames[p.id] = p.name; });

    const promptIds = Object.keys(incrementsByPrompt);
    if (promptIds.length === 0) return;

    const incrementParticipants = incrementParticipantsOf(views.meeting.meta?.participants);

    const modal = document.getElementById('ai-saved-view');

    // Level 1: prompt tabs
    const promptTabsHtml = promptIds.map(function(pid, i) {
        var name = promptNames[pid] || pid;
        var isActive = i === 0 ? ' active' : '';
        return '<button class="tab-btn' + isActive + '" data-prompt-id="' + escapeHtml(pid) +
            '" onclick="switchPromptTab(\'' + escapeJsString(meetingId) + '\', \'' + escapeJsString(pid) + '\')">' +
            escapeHtml(name) + '</button>';
    }).join('');
    modal.querySelector('.modal-tabs').innerHTML = promptTabsHtml;

    // Body: version sub-tabs + content area
    modal.querySelector('.modal-body').innerHTML =
        '<div class="increment-participant-toolbar" id="increment-participant-toolbar">' +
            '<label for="increment-participant-select">Participant</label>' +
            '<select id="increment-participant-select" onchange="switchIncrementParticipant(this.value)"></select>' +
        '</div>' +
        '<div class="increment-version-tabs" id="version-tabs"></div>' +
        '<div id="increment-content" class="ai-tab-content active"><div class="loading">Loading...</div></div>';

    modal.querySelector('.modal-footer').innerHTML =
        '<button class="btn" onclick="copyAiResponse()">Copy</button>' +
        '<button class="btn ai-entry" onclick="regeneratePrompt()">Regenerate</button>' +
        '<button class="btn" onclick="closeAiModal()">Close</button>';

    // Store state
    _incrementState = incrementStateFor(meetingId, incrementsByPrompt, promptNames, incrementParticipants, previous);

    const participantSelect = document.getElementById('increment-participant-select');
    incrementParticipants.forEach(function(participant) {
        const option = document.createElement('option');
        option.value = participant.id || '';
        option.textContent = participant.name;
        participantSelect.appendChild(option);
    });

    participantSelect.value = _incrementState.currentParticipantId || '';
    switchPromptTab(meetingId, _incrementState.currentPromptId);
}

// The participant choices of my-increment: the user (every local name) first,
// then each other participant once by name, the system participant left out.
function incrementParticipantsOf(meetingParticipantMap) {
    const meetingParticipants = Object.entries(meetingParticipantMap || {});
    const localNames = meetingParticipants
        .filter(function(entry) {
            return entry[0] !== SYSTEM_PARTICIPANT_ID && entry[1].is_local;
        })
        .map(function(entry) { return entry[1].name || entry[0]; });
    const seenParticipantNames = new Set(localNames);
    const otherParticipants = [];
    meetingParticipants.forEach(function(entry) {
        if (entry[0] === SYSTEM_PARTICIPANT_ID || entry[1].is_local) return;
        const name = entry[1].name || entry[0];
        if (seenParticipantNames.has(name)) return;
        seenParticipantNames.add(name);
        otherParticipants.push({ id: entry[0], name: name });
    });
    return [{
        id: null,
        name: localNames.length > 0 ? localNames.join(', ') : 'Me'
    }].concat(otherParticipants);
}

function incrementStateFor(meetingId, incrementsByPrompt, promptNames, participants, previous) {
    const promptIds = Object.keys(incrementsByPrompt);
    return {
        meetingId: meetingId,
        incrementsByPrompt: incrementsByPrompt,
        promptNames: promptNames,
        currentPromptId: previous && promptIds.includes(previous.currentPromptId) ? previous.currentPromptId : promptIds[0],
        currentVersion: null,
        currentParticipantId: previous ? previous.currentParticipantId : null,
        participants: participants,
        pendingGenerations: previous ? previous.pendingGenerations : new Set(),
        generationErrors: previous ? previous.generationErrors : {},
        content: '',
        selectionRevision: 0
    };
}

function switchPromptTab(meetingId, promptId) {
    if (!_incrementState || _incrementState.meetingId !== meetingId) return;
    _incrementState.needsRefresh = false;
    aiContentRequest++;
    _incrementState.selectionRevision++;
    _incrementState.content = '';
    stopIncrementPoll();
    // Update Level 1 prompt tab active state
    document.querySelectorAll('#ai-saved-view .modal-tabs .tab-btn').forEach(function(btn) {
        btn.classList.toggle('active', btn.dataset.promptId === promptId);
    });

    _incrementState.currentPromptId = promptId;

    showIncrementParticipantToolbar(promptId === 'my-increment');
    var metas = promptVersions(_incrementState, promptId);
    var versionTabsContainer = document.getElementById('version-tabs');

    if (metas.length === 0) {
        if (versionTabsContainer) versionTabsContainer.innerHTML = '';
        _incrementState.currentVersion = null;
        renderMissingIncrement();
        return;
    }

    // Build Level 2 version tabs
    var latestVersion = metas[metas.length - 1].version;
    _incrementState.currentVersion = latestVersion;

    if (versionTabsContainer) {
        versionTabsContainer.innerHTML = versionTabsHtml(metas, latestVersion, meetingId, promptId);
    }

    loadIncrementContent(meetingId, promptId, latestVersion);
}

function showIncrementParticipantToolbar(shown) {
    var participantToolbar = document.getElementById('increment-participant-toolbar');
    if (participantToolbar) {
        participantToolbar.style.display = shown ? '' : 'none';
    }
}

// The saved versions of a prompt; for my-increment only the chosen participant's.
function promptVersions(state, promptId) {
    var metas = state.incrementsByPrompt[promptId] || [];
    if (promptId !== 'my-increment') return metas;
    return metas.filter(function(meta) {
        return (meta.participant_id || null) === state.currentParticipantId;
    });
}

function versionTabsHtml(metas, latestVersion, meetingId, promptId) {
    return metas.map(function(inc) {
        var date = new Date(inc.generated_at);
        var timeStr = date.toLocaleTimeString('ru-RU', { hour: '2-digit', minute: '2-digit' });
        var isActive = inc.version === latestVersion ? ' active' : '';
        var statusIcon = inc.status === 'failed' ? ' !' : inc.status === 'generating' ? ' ...' : '';
        return '<button class="version-tab-btn' + isActive + '" data-version="' + inc.version +
            '" onclick="switchIncrementVersion(\'' + escapeJsString(meetingId) + '\', \'' + escapeJsString(promptId) + '\', ' + inc.version +
            ')">v' + inc.version + ' <small style="opacity:.6">' + timeStr + '</small>' +
            statusIcon + '</button>';
    }).join('');
}

function renderMissingIncrement() {
    const state = _incrementState;
    if (!state) return;
    const key = state.currentParticipantId || '__local__';
    const isParticipantIncrement = state.currentPromptId === 'my-increment';
    const pending = isParticipantIncrement && state.pendingGenerations.has(key);
    const error = isParticipantIncrement && state.generationErrors[key];
    document.getElementById('increment-content').innerHTML = pending
        ? '<div class="loading">Generating increment...</div>'
        : (error ? '<div class="error">Generation failed: ' + escapeHtml(error) + '</div>' :
            '<div class="empty">Сохранённых версий пока нет.</div>') +
            (isParticipantIncrement ? '<button class="btn ai-entry" onclick="generateParticipantIncrement()">Создать сохранённый результат</button>' : '');
}

function switchIncrementParticipant(participantId) {
    if (!_incrementState) return;

    _incrementState.currentParticipantId = participantId || null;
    switchPromptTab(_incrementState.meetingId, _incrementState.currentPromptId);
}

async function generateParticipantIncrement() {
    if (!participantIncrementShown(_incrementState)) return;

    const state = _incrementState;
    const meetingId = state.meetingId;
    const participantId = state.currentParticipantId;
    const pendingKey = participantId || '__local__';
    const container = document.getElementById('increment-content');

    if (state.pendingGenerations.has(pendingKey)) {
        showGeneratingIncrement(container);
        return;
    }

    state.pendingGenerations.add(pendingKey);
    delete state.generationErrors[pendingKey];
    showGeneratingIncrement(container);

    try {
        await requestParticipantIncrement(meetingId, participantId);

        const increments = await api.getIncrements(meetingId);
        if (_incrementState !== state) return;
        state.incrementsByPrompt = increments;
        state.needsRefresh = true;

        if (participantIncrementShown(state, participantId)) {
            switchPromptTab(meetingId, 'my-increment');
        }
    } catch (e) {
        if (_incrementState === state) state.generationErrors[pendingKey] = e.message;
    } finally {
        finishParticipantGeneration(state, pendingKey, participantId);
    }
}

function finishParticipantGeneration(state, pendingKey, participantId) {
    state.pendingGenerations.delete(pendingKey);
    if (_incrementState === state && participantIncrementShown(state, participantId) &&
        state.currentVersion == null) renderMissingIncrement();
}

// The saved view shows the my-increment prompt (of that participant, when given).
function participantIncrementShown(state, participantId = state?.currentParticipantId) {
    return aiModalSession?.mode === 'saved' && !!state && state.currentPromptId === 'my-increment' &&
        state.currentParticipantId === participantId;
}

function showGeneratingIncrement(container) {
    if (container) container.innerHTML = '<div class="loading">Generating increment...</div>';
}

async function requestParticipantIncrement(meetingId, participantId) {
    const params = new URLSearchParams();
    if (participantId) params.set('participant_id', participantId);
    const query = params.toString();
    const res = await fetch('/api/meetings/' + encodeURIComponent(meetingId) +
        '/increments/my-increment/generate' + (query ? '?' + query : ''), { method: 'POST' });
    if (!res.ok) {
        const err = await res.json().catch(function() { return {}; });
        throw new Error(err.detail || 'Generation failed');
    }
    const generation = await res.json();
    if (generation.status === 'skipped') {
        throw new Error(generation.message || 'No new segments to process');
    }
}

function switchIncrementVersion(meetingId, promptId, version) {
    if (!_incrementState) return;
    _incrementState.selectionRevision++;
    stopIncrementPoll();

    if (_incrementState) {
        _incrementState.currentVersion = version;
    }

    document.querySelectorAll('#version-tabs .version-tab-btn').forEach(function(btn) {
        btn.classList.toggle('active', parseInt(btn.dataset.version, 10) === version);
    });

    loadIncrementContent(meetingId, promptId, version);
}

function stripYamlFrontmatter(text) {
    if (!text || !text.startsWith('---')) return text;
    const match = text.substring(3).match(/\n---\s*\n/);
    if (!match) return text;
    return text.substring(3 + match.index + match[0].length).trim();
}

async function loadIncrementContent(meetingId, promptId, version) {
    if (!aiModalSession || aiModalSession.mode !== 'saved') return;
    const session = aiModalSession;
    const state = _incrementState;
    const request = ++aiContentRequest;
    const isCurrent = () => aiModalSession === session && session.mode === 'saved' &&
        _incrementState === state && request === aiContentRequest;
    stopIncrementPoll();

    const container = document.getElementById('increment-content');
    if (!container) return;

    state.content = '';
    container.innerHTML = '<div class="loading">Loading...</div>';

    try {
        const result = await api.getIncrement(meetingId, promptId, version);
        if (!isCurrent()) return;
        if (showIncrementResult(container, state, promptId, result)) {
            // The placeholder resolves to completed/failed once the backend
            // finishes. Poll until then — otherwise this view stays on this
            // message until a manual page refresh. The stopIncrementPoll at the
            // top of this function makes each re-entry cancel the previous
            // tick, so no timers stack. (incrementPollTimer was declared and
            // cleared everywhere but never actually started.)
            incrementPollTimer = setInterval(function() {
                loadIncrementContent(meetingId, promptId, version);
            }, 2000);
        }
    } catch (e) {
        if (!isCurrent()) return;
        container.innerHTML = '<div class="error">Failed to load: ' + escapeHtml(e.message) + '</div>';
    }
}

// Shows a loaded version; true while it is still generating.
function showIncrementResult(container, state, promptId, result) {
    if (!result) {
        container.innerHTML = '<div class="error">Version not found</div>';
        return false;
    }

    const { meta, content } = result;

    if (meta.status === 'failed') {
        const errorMsg = meta.error || 'Generation failed';
        container.innerHTML = '<div class="error">Generation failed: ' + escapeHtml(errorMsg) + '</div>';
        state.content = '';
        return false;
    }

    if (meta.status === 'generating') {
        container.innerHTML = '<div class="loading">Generation in progress...</div>';
        return true;
    }

    // status === 'completed'
    const strippedContent = stripYamlFrontmatter(content);
    const promptName = (_incrementState && _incrementState.promptNames[promptId]) || promptId;
    container.innerHTML =
        '<div class="increment-result-meta">' +
            '<span class="increment-model-badge">Model: ' + escapeHtml(incrementModelLabel(meta)) + '</span>' +
            '<span class="increment-result-details">' + escapeHtml(incrementDetailsLabel(meta, promptName)) + '</span>' +
        '</div>' +
        '<div class="ai-answer">' + renderMarkdown(strippedContent) + '</div>';

    state.content = strippedContent;
    return false;
}

function incrementModelLabel(meta) {
    const providerName = meta.provider === 'codex' ? 'Codex' : meta.provider === 'claude' ? 'Claude' : (meta.provider || '');
    return [providerName, meta.model || 'Model unavailable', meta.reasoning_effort || meta.effort]
        .filter(Boolean).join(' · ');
}

function incrementDetailsLabel(meta, promptName) {
    const durationStr = meta.duration_seconds != null ? meta.duration_seconds.toFixed(1) + 's' : '';
    const participantStr = meta.participant_name ? ' · ' + meta.participant_name : '';
    return promptName + participantStr + ' · v' + meta.version + ' · ' + meta.segment_count + ' segments' +
        (durationStr ? ' · ' + durationStr : '');
}

async function regeneratePrompt() {
    const session = aiModalSession;
    const state = _incrementState;
    if (!session || session.mode !== 'saved' || !state) return;
    aiContentRequest++;
    const selectionRevision = state.selectionRevision;
    stopIncrementPoll();
    // _incrementState is the state checked above: nothing awaited yet.
    var meetingId = state.meetingId;
    var promptId = state.currentPromptId;
    var participantId = promptId === 'my-increment' ? state.currentParticipantId : null;

    if (!meetingId || !promptId) return;

    // Show generating state
    state.content = '';
    var container = document.getElementById('increment-content');
    if (container) container.innerHTML = '<div class="loading">Generating...</div>';

    await runRegeneration({ session, state, selectionRevision, container, meetingId, promptId, participantId });
}

// The modal and the saved increments a regeneration started from are still shown.
function regenerationOpen(job) {
    return aiModalSession === job.session && _incrementState === job.state;
}

// ...and the user has not moved to another mode, prompt, participant or version.
function regenerationCurrent(job) {
    return regenerationOpen(job) && job.session.mode === 'saved' &&
        job.selectionRevision === job.state.selectionRevision;
}

function showRegenerationNote(job, html) {
    if (regenerationCurrent(job) && job.container) job.container.innerHTML = html;
}

async function runRegeneration(job) {
    try {
        var result = await requestRegeneration(job.meetingId, job.promptId, job.participantId);
        if (!regenerationOpen(job)) return;
        if (result.status === 'skipped') {
            showRegenerationNote(job, '<div class="empty">' + escapeHtml(result.message || 'No new segments') + '</div>');
            return;
        }
        await refreshRegeneratedIncrements(job);
    } catch (e) {
        showRegenerationNote(job, '<div class="error">Regeneration failed: ' + escapeHtml(e.message) + '</div>');
    }
}

async function requestRegeneration(meetingId, promptId, participantId) {
    // force=true: regenerate over the full transcript. Without it a finished
    // meeting (last version already covers every segment) skips with
    // "No new segments to process".
    var params = new URLSearchParams({ force: 'true' });
    if (participantId) params.set('participant_id', participantId);
    var res = await fetch('/api/meetings/' + encodeURIComponent(meetingId) +
        '/increments/' + encodeURIComponent(promptId) + '/generate?' + params.toString(), { method: 'POST' });
    if (!res.ok) {
        var err = await res.json().catch(function() { return {}; });
        throw new Error(err.detail || 'Generation failed');
    }
    return res.json();
}

// Refresh the stored increments view
async function refreshRegeneratedIncrements(job) {
    var [prompts, increments] = await Promise.all([
        api.getPrompts(),
        api.getIncrements(job.meetingId)
    ]);
    if (!regenerationOpen(job)) return;
    job.state.incrementsByPrompt = increments;
    job.state.needsRefresh = job.selectionRevision === job.state.selectionRevision;
    if (regenerationCurrent(job)) showStoredIncrements(job.meetingId, increments, prompts);
}

// Each returns true when it ended the stream, which renders on its own.
function onAiStreamStart(data, states) {
    const { provider, name } = data;
    if (!provider) return false;
    aiProviderNames[provider] = name || provider;
    states[provider] = { status: 'running', error: '' };
    if (!activeAiTab) activeAiTab = provider;
    return false;
}

function onAiStreamText(data, states) {
    const { type, provider, text } = data;
    if (!states[provider]) return false;
    aiResponses[provider] = text;
    states[provider].status = type === 'done' ? 'done' : 'running';
    return false;
}

function onAiStreamError(data, states) {
    const { provider, message } = data;
    if (states[provider]) {
        states[provider].error = message || 'Анализ завершился с ошибкой';
        states[provider].status = 'done';
        return false;
    }
    aiModalSession.runError = message || 'Не удалось запустить анализ';
    finishAiStream();
    return true;
}

function onAiStreamComplete(_data, states) {
    if (!Object.keys(states).length) aiModalSession.runError = 'Нет доступных провайдеров для анализа.';
    finishAiStream();
    return true;
}

const AI_STREAM_HANDLERS = new Map([
    ['start', onAiStreamStart],
    ['chunk', onAiStreamText],
    ['done', onAiStreamText],
    ['error', onAiStreamError],
    ['complete', onAiStreamComplete]
]);

function handleAiStreamEvent(data) {
    if (!aiModalSession) return;
    const handler = AI_STREAM_HANDLERS.get(data.type);
    if (handler && handler(data, aiModalSession.providerStates)) return;
    renderNewAnalysis();
}

function renderMarkdown(text) {
    // Simple markdown renderer for headers, lists, bold, italic
    let html = escapeHtml(text);

    // Headers: ## Header
    html = html.replace(/^## (.+)$/gm, '<h3>$1</h3>');
    html = html.replace(/^### (.+)$/gm, '<h4>$1</h4>');

    // Bold: **text** or __text__
    html = html.replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>');
    html = html.replace(/__(.+?)__/g, '<strong>$1</strong>');

    // Italic: *text* or _text_
    html = html.replace(/\*([^*]+)\*/g, '<em>$1</em>');
    html = html.replace(/_([^_]+)_/g, '<em>$1</em>');

    // Code: `code`
    html = html.replace(/`([^`]+)`/g, '<code>$1</code>');

    // Lists: - item or * item
    html = html.replace(/^- (.+)$/gm, '<li>$1</li>');
    html = html.replace(/^\* (.+)$/gm, '<li>$1</li>');

    // Wrap consecutive <li> in <ul>
    html = html.replace(/(<li>.*<\/li>\n?)+/g, '<ul>$&</ul>');

    // Line breaks for remaining text
    html = html.replace(/\n/g, '<br>');

    // Clean up extra <br> after block elements
    html = html.replace(/<\/h3><br>/g, '</h3>');
    html = html.replace(/<\/h4><br>/g, '</h4>');
    html = html.replace(/<\/ul><br>/g, '</ul>');
    html = html.replace(/<br><ul>/g, '<ul>');

    return html;
}

function switchAiTab(provider) {
    if (!aiModalSession || !aiProviderNames[provider]) return;
    activeAiTab = provider;
    document.querySelectorAll('#ai-provider-tabs .tab-btn').forEach(function(btn) {
        btn.classList.toggle('active', btn.dataset.provider === provider);
    });
    document.querySelectorAll('#ai-new-content .ai-tab-content').forEach(function(content) {
        content.classList.toggle('active', content.id === `ai-response-${provider}`);
    });
}

function closeAiModal() {
    if (aiEventSource) {
        aiEventSource.close();
        aiEventSource = null;
    }
    stopIncrementPoll();
    aiModalSession = null;
    _incrementState = null;
    aiContentRequest++;
    document.getElementById('ai-modal').style.display = 'none';
}

function copyAiResponse() {
    if (!aiModalSession) return;
    const text = aiModalSession.mode === 'saved' ? _incrementState?.content : aiResponses[activeAiTab];
    if (text) {
        const pane = document.getElementById(aiModalSession.mode === 'saved' ? 'ai-saved-view' : 'ai-new-view');
        const btn = pane.querySelector('.modal-footer .btn[onclick="copyAiResponse()"]');
        navigator.clipboard.writeText(text).then(() => {
            const originalText = btn.textContent;
            btn.textContent = 'Copied!';
            setTimeout(() => btn.textContent = originalText, 1500);
        });
    }
}


function formatTime(seconds) {
    const m = Math.floor(seconds / 60);
    const s = Math.floor(seconds % 60);
    return `${m}:${s.toString().padStart(2, '0')}`;
}

// --- Init ---

document.addEventListener('DOMContentLoaded', () => {
    router.init();
    initCopilotPanel();
    loadPrivacy();
});
document.addEventListener('visibilitychange', () => {
    if (!document.hidden) loadPrivacy();
});
