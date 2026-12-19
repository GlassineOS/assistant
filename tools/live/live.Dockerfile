# The image for the live run of the app (tools/live/run.sh): the dev image plus headless sway, a
# screenshot tool, a virtual keyboard, PipeWire with its session manager, and Python for the
# fake service. Build: docker build -t glassine-assistant-live -f tools/live/live.Dockerfile tools/live
FROM glassine-assistant-dev
RUN apk add --no-cache sway grim wtype pipewire pipewire-tools wireplumber pipewire-spa-tools wlrctl \
        dbus python3 font-dejavu mesa-dri-gallium mesa-egl
