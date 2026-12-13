# DatStrike game server. Build context: the repo root, with the baked paks in assets/baked
# (bake them first; see docs/DEVELOPMENT.md "Deployment"). The image contains the server binary and the paks.
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY data data
RUN cargo build -p server --release --locked

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 datstrike
COPY --from=build /src/target/release/server /usr/local/bin/datstrike-server
COPY assets/baked/de_dust2.pak assets/baked/fy_snow.pak assets/baked/de_dust2_snow.pak assets/baked/de_dust2_crancy.pak assets/baked/de_dust2_magyar.pak assets/baked/de_dust2_press.pak assets/baked/common.pak /srv/datstrike/
USER datstrike
EXPOSE 27015
CMD ["datstrike-server", "--assets", "/srv/datstrike"]
