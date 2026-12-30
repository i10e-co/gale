import { useEffect, useState } from 'react'
import { createClient } from './client'

const api = createClient('')
type Job = Awaited<ReturnType<typeof api['jobs.start']>>
type Session = Awaited<ReturnType<typeof api['jobs.open']>>

function Entry({ label, button, submit }: {
  label: string; button: string; submit: (value: string) => void
}) {
  return <form onSubmit={event => {
    event.preventDefault()
    submit(String(new FormData(event.currentTarget).get('value')))
  }}>
    <label>{label} <input name="value" required /></label>
    <button>{button}</button>
  </form>
}

export default function App() {
  const [token, setToken] = useState('')
  // Signing out unmounts the dashboard: no jobs or cursors cross accounts.
  if (token) return <Dashboard token={token} signOut={() => setToken('')} />
  return <form onSubmit={event => {
    event.preventDefault()
    setToken(String(new FormData(event.currentTarget).get('token')).trim())
  }}>
    <label>Demo bearer token <input type="password" name="token" required /></label>
    <button>Connect</button>
  </form>
}

function Dashboard({ token, signOut }: { token: string; signOut: () => void }) {
  const [jobs, setJobs] = useState<Job[]>([])
  const [sessions, setSessions] = useState<Session[]>([])
  const [error, setError] = useState('')
  const [status, setStatus] = useState('Connecting…')
  const [paused, setPaused] = useState(false)
  const headers = { Authorization: `Bearer ${token}` }

  useEffect(() => {
    if (paused) return
    const controller = new AbortController()
    const { signal } = controller
    let lastEventId = ''
    let timer: ReturnType<typeof setTimeout> | undefined
    async function watch() {
      try {
        const events = api['jobs.watch']({}, {
          headers: { Authorization: `Bearer ${token}` }, signal, lastEventId,
        })
        for await (const { id, data } of events) {
          if (signal.aborted) return
          setJobs(data.jobs)
          setSessions(data.sessions)
          lastEventId = id
          setStatus('Live')
        }
      } catch (e) {
        if (signal.aborted) return
        if ((e as { status?: number }).status === 401) {
          setStatus('Authentication failed. Sign out and try another token.')
          return
        }
      }
      if (!signal.aborted) {
        setStatus('Reconnecting or awaiting changes…')
        timer = setTimeout(watch, 1500)
      }
    }
    void watch()
    return () => { controller.abort(); clearTimeout(timer) }
  }, [token, paused])

  // Only snapshots update the list. A slow command reply must never roll it back.
  async function command(request: Promise<Job | Session>) {
    setError('')
    try { await request }
    catch (e) { setError((e as Error).message || 'Command failed') }
  }

  return <main>
    <h1>Report queue</h1>
    <p role="status">{paused ? 'Offline — jobs still run' : status}</p>
    <button onClick={() => setPaused(!paused)}>{paused ? 'Reconnect' : 'Disconnect feed'}</button>
    <button onClick={signOut}>Sign out</button>
    <h2>Standalone report</h2>
    <Entry label="Report title" button="Start report"
      submit={title => void command(api['jobs.start']({ title }, { headers }))} />
    <h2>Sessions</h2>
    <Entry label="Session name" button="Open session"
      submit={name => void command(api['jobs.open']({ name }, { headers }))} />
    {sessions.map(({ id: sessionId, name, closed }) => <section key={sessionId}>
      <h3>Session #{sessionId}: {name}{closed && ' (closed)'}</h3>
      {!closed && <>
        <Entry label="Report title" button={`Run in #${sessionId}`}
          submit={title => void command(api['jobs.run']({ title, sessionId }, { headers }))} />
        <button onClick={() => command(api['jobs.close']({ sessionId }, { headers }))}>
          Close session #{sessionId} and cancel active reports
        </button>
      </>}
    </section>)}
    {error && <p role="alert">{error}</p>}
    <h2>All reports</h2>
    {jobs.map(({ id, title, phase, published, trusted, agents, sessionId, pending }) => {
      const decide = (choice: string) => {
        if (pending) return command(api['jobs.decide']({ id, revision: pending.revision, choice }, { headers }))
      }
      return <article key={id}>
        <h3>#{id} {title} · {sessionId ? `Session #${sessionId}` : 'Standalone'}</h3>
        <p>{phase} · {published}/3 pages published {trusted && '· trusted for this report'}</p>
        <ul>{agents.map(agent => <li key={agent.id}>
          {agent.role} #{agent.id}: {agent.phase}
          {agent.parentId >= 0 && ` (parent #${agent.parentId})`}
        </li>)}</ul>
        {pending && <fieldset>
          <legend>Simulate {pending.action} for page agent #{pending.agentId}?</legend>
          <button onClick={() => decide('once')}>Allow once</button>
          <button onClick={() => decide('trust')}>Trust remaining pages of #{id}</button>
          <button onClick={() => decide('deny')}>Deny and end</button>
        </fieldset>}
        {['waiting', 'preparing', 'publishing'].includes(phase) &&
          <button onClick={() => command(api['jobs.stop']({ id }, { headers }))}>Cancel #{id}</button>}
      </article>
    })}
  </main>
}
