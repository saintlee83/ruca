locals {
  name     = "ruca-${var.cell_id}"
  registry = "${var.region}-docker.pkg.dev"
  image    = "${local.registry}/${var.project_id}/${var.artifact_repository}/${var.image_name}@${var.image_digest}"
  origin   = "https://${var.hostname}"
  network  = "projects/${var.project_id}/global/networks/${var.network}"
  config = {
    project  = var.project_id, region = var.region, hostname = var.hostname, origin = local.origin
    registry = local.registry, image = local.image, issuer = var.host_jwt_issuer, audience = var.host_jwt_audience
    secrets  = var.secret_versions
  }
}

resource "google_service_account" "cell" {
  project      = var.project_id
  account_id   = "${local.name}-vm"
  display_name = "Ruca relay cell ${var.cell_id}"
}

resource "google_artifact_registry_repository_iam_member" "pull" {
  project    = var.project_id
  location   = var.region
  repository = var.artifact_repository
  role       = "roles/artifactregistry.reader"
  member     = "serviceAccount:${google_service_account.cell.email}"
}

resource "google_secret_manager_secret_iam_member" "read" {
  for_each  = toset([for ref in var.secret_versions : split("/", ref)[0]])
  project   = var.project_id
  secret_id = each.key
  role      = "roles/secretmanager.secretAccessor"
  member    = "serviceAccount:${google_service_account.cell.email}"
}

resource "google_compute_address" "cell" {
  project = var.project_id
  region  = var.region
  name    = local.name
}

resource "google_compute_firewall" "tls" {
  project                 = var.project_id
  name                    = "${local.name}-https"
  network                 = local.network
  source_ranges           = var.allowed_ipv4_cidrs
  target_service_accounts = [google_service_account.cell.email]
  allow {
    protocol = "tcp"
    ports    = ["443"]
  }
}

resource "google_compute_disk" "state" {
  project         = var.project_id
  zone            = var.zone
  name            = "${local.name}-state"
  type            = "pd-balanced"
  size            = 20
  deletion_policy = "ABANDON"
  lifecycle {
    precondition {
      condition     = can(regex("^${var.region}-[a-z]$", var.zone))
      error_message = "The state disk and VM need a zone in the selected region."
    }
  }
}

resource "google_compute_instance" "cell" {
  project      = var.project_id
  name         = local.name
  zone         = var.zone
  machine_type = "e2-small"
  boot_disk {
    auto_delete = true
    initialize_params {
      image = "projects/debian-cloud/global/images/${var.debian_image}"
      size  = 20
      type  = "pd-balanced"
    }
  }
  attached_disk {
    source      = google_compute_disk.state.id
    device_name = "ruca-state"
    mode        = "READ_WRITE"
  }
  network_interface {
    network    = local.network
    subnetwork = "projects/${var.project_id}/regions/${var.region}/subnetworks/${var.subnetwork}"
    stack_type = "IPV4_ONLY"
    access_config {
      nat_ip = google_compute_address.cell.address
    }
  }
  service_account {
    email  = google_service_account.cell.email
    scopes = ["https://www.googleapis.com/auth/cloud-platform"]
  }
  shielded_instance_config {
    enable_secure_boot          = true
    enable_vtpm                 = true
    enable_integrity_monitoring = true
  }
  metadata = { block-project-ssh-keys = "true", enable-oslogin = "TRUE" }
  metadata_startup_script = templatefile("${path.module}/startup.sh.tftpl", {
    config = base64encode(jsonencode(local.config))
    runner = filebase64("${path.module}/cell.py")
  })
  lifecycle {
    precondition {
      condition     = endswith(var.hostname, ".${var.director_hostname}") && can(regex("^[a-z0-9-]+(\\.[a-z0-9-]+)+$", var.director_hostname))
      error_message = "Choose a cell hostname beneath the director so its probe origin is accepted."
    }
  }
  depends_on = [google_artifact_registry_repository_iam_member.pull, google_secret_manager_secret_iam_member.read]
}

output "cell" {
  value = {
    cellId  = var.cell_id, cellUrl = local.origin, region = var.region, probeOrigin = local.origin
    address = google_compute_address.cell.address, stateDisk = google_compute_disk.state.id
  }
}
