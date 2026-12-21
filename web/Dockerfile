FROM golang:1.25-alpine AS build
WORKDIR /build
COPY web/go.* ./
RUN go mod download
COPY web/*.go ./
COPY web/templates templates
RUN go test ./...
RUN CGO_ENABLED=0 go build -o /web .
FROM alpine:3
WORKDIR /srv
COPY --from=build /web /usr/local/bin/grackle-web
COPY web/static static
COPY assets/default assets/default
COPY web/pkg/grackle.js web/pkg/grackle_bg.wasm web/play.js ./pkg/
COPY web/pkg/media ./pkg/media
RUN cd pkg && sha256sum play.js grackle.js grackle_bg.wasm > sums && sha256sum sums | cut -d " " -f1 > version
RUN mkdir bundles && chown 65534:65534 bundles
USER 65534:65534
EXPOSE 8080
ENTRYPOINT ["grackle-web"]
