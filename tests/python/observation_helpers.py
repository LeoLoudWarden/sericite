def capture_events(engine):
    events = []
    engine.observe(events.append)
    return events
