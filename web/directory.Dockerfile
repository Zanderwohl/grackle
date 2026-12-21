FROM golang:1.25-alpine AS build
WORKDIR /build
COPY web/go.* ./
RUN go mod download
COPY web/cmd/directory cmd/directory
RUN go test ./cmd/directory && CGO_ENABLED=0 go build -o /directory ./cmd/directory
FROM scratch
COPY --from=build /directory /directory
USER 65534:65534
EXPOSE 8080
ENTRYPOINT ["/directory"]
