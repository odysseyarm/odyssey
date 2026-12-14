// Preserve keyboard focus and scroll position while the host state is unchanged.
const current = document.querySelector('main');
async function refresh() {
    try {
        const response = await fetch('/', {signal: AbortSignal.timeout(8000)});
        if (!response.ok) throw Error();
        const next = new DOMParser().parseFromString(await response.text(), 'text/html');
        if (next.querySelector('main').innerHTML !== current.innerHTML) {
            location.replace('/');
            return;
        }
        document.querySelector('[role=alert]')?.remove();
        current.inert = false;
    } catch {
        current.inert = true;
        if (!document.querySelector('[role=alert]')) {
            const alert = document.createElement('p');
            alert.role = 'alert';
            alert.textContent = 'Connection lost. Reconnecting…';
            current.before(alert);
        }
    }
    setTimeout(refresh, 2000);
}
setTimeout(refresh, 2000);
